//! Validation and normalization of the Ruby runtime's evidence records.
//!
//! Each Supercov-hooked Ruby interpreter publishes commit-framed JSON records into
//! its own mmap: the process identity, every phase it entered (with the exact
//! test identity that phase stands for), runner outcomes, first-sighting hits,
//! decision vectors and any measurement limitation the runtime detected. The
//! one-byte commit marker is written last, so records completed before a hard
//! kill remain readable while a torn tail stays inert. Rust joins those records
//! into the shared frontend protocol; the runtime never computes a verdict.

use crate::fault_fs as fs;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use memmap2::MmapOptions;
use serde::Deserialize;
use serde_json::json;
use supercov_contracts::{
    AttributionPrecision, ExecutionModel, FrontendAttribution, FrontendLimitation,
    FrontendLimitationScope, FrontendRunDeclaration, FrontendRunnerDeclaration,
    LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::{
    coverage_analysis::McdcVector,
    coverage_report::{
        CoverageManifest, CoverageModelDeclaration, CoveragePhase, CoverageReportRequest,
        DecisionMeta, DecisionSnapshot, ExecutionScope, ExitCodeInput, PersistedCoverageModel,
        RawTestResult, RuntimeSnapshot, TestProvenance,
    },
    evidence_archive::EvidenceArchiveEntry,
};

pub const RUBY_EVIDENCE_VERSION: u32 = 1;
pub const RUBY_FRONTEND_VERSION: &str = "ruby-coverage-v1";
pub const RSPEC_RUNNER: &str = "rspec";
pub const MINITEST_RUNNER: &str = "minitest";
pub const TEST_UNIT_RUNNER: &str = "test-unit";
pub const CUCUMBER_RUNNER: &str = "cucumber";

const TRANSPORT_MAGIC: &[u8; 8] = b"SCVRUBY1";
/// Version 2 checksums records with CRC-32; version 1, which the runtime
/// writes where it cannot load zlib, with FNV-1a.
const TRANSPORT_VERSION: u32 = 2;
const TRANSPORT_VERSION_FNV: u32 = 1;
const TRANSPORT_HEADER_SIZE: usize = 64;
const TRANSPORT_RECORD_HEADER_SIZE: usize = 16;
const TRANSPORT_MAX_RECORD_SIZE: usize = 4 * 1024 * 1024;

fn default_runner() -> String {
    RSPEC_RUNNER.into()
}

fn ruby_runner(runner: &str) -> bool {
    matches!(
        runner,
        RSPEC_RUNNER | MINITEST_RUNNER | TEST_UNIT_RUNNER | CUCUMBER_RUNNER
    )
}

use crate::served_tests::{REQUEST_WORKER, ServedTest};

/// Every field the runtime writes is named so `deny_unknown_fields` keeps
/// the record shape frozen, even where Rust does not read the value yet.
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
#[serde(tag = "t", rename_all = "lowercase", deny_unknown_fields)]
enum Record {
    Process {
        v: u32,
        run: String,
        pid: u64,
        worker: String,
        ruby: String,
        executable: String,
        argv: Vec<String>,
        /// `exact` when every statement of an instrumented file is probed
        /// test by test (Ruby 3.4+); absent or `first` when lines come from
        /// Coverage's one-shot lines, credited to the first test only.
        #[serde(default)]
        lines: Option<String>,
    },
    Worker {
        worker: String,
    },
    /// A file fell back to Coverage's one-shot lines mid-run: from here its
    /// lines are credited to the first test that runs them.
    Lines {
        mode: String,
    },
    Phase {
        ctx: u64,
        at: i64,
        worker: String,
        test: String,
        retry: usize,
        phase: String,
    },
    Outcome {
        worker: String,
        test: String,
        retry: usize,
        phase: String,
        outcome: String,
        xfail: bool,
        #[serde(default = "default_runner")]
        runner: String,
        /// Where the runner says the test is defined. Absent for adapters or
        /// synthesised methods that cannot name a file.
        #[serde(default)]
        file: Option<String>,
        /// The test's tags: RSpec metadata set to true and its `type`, or a
        /// Cucumber scenario's tags.
        #[serde(default)]
        tags: Vec<String>,
        /// What the test says it does, where its identity is a position:
        /// RSpec's full description, a Cucumber scenario's name.
        #[serde(default)]
        title: Option<String>,
    },
    Hit {
        ctx: u64,
        id: String,
    },
    /// Names for the numbers `hits` records use, in order from `first`: the
    /// runtime writes each id once per process and a number after that.
    Ids {
        first: usize,
        names: Vec<String>,
    },
    /// One context's hits since the last boundary, by number.
    Hits {
        ctx: u64,
        n: Vec<usize>,
    },
    Dec {
        ctx: u64,
        id: String,
        v: String,
        o: u8,
    },
    /// An infection probe's outcomes at mutants' sites
    /// (`file:L:C-EL:EC#kind`) in one context since the last boundary: the
    /// ids by number, as `hits` names them, each with its outcomes as bits
    /// (1 `same`, 2 `differs`, 4 `unknown`).
    Cmps {
        ctx: u64,
        n: Vec<usize>,
        o: Vec<u8>,
    },
    /// The first assertion of a call phase: what the context recorded before
    /// this record is the assertion's evidence too.
    Assert {
        ctx: u64,
    },
    Limitation {
        id: String,
        reason: String,
        #[serde(default)]
        file: Option<String>,
        #[serde(default)]
        obligation: Option<String>,
    },
    Exit {
        at: i64,
    },
}

#[derive(Debug)]
pub enum RubyEvidenceError {
    Io(String),
    UnsafeEntry(String),
    InvalidRecord {
        file: String,
        line: usize,
        reason: String,
    },
    InvalidTransport {
        file: String,
        reason: String,
    },
    DroppedRecords {
        file: String,
        count: u64,
    },
    RunMismatch {
        expected: String,
        actual: String,
    },
    UnsupportedVersion(u32),
    UnknownContext {
        file: String,
        line: usize,
        context: u64,
    },
    UnknownObligation(String),
    InvalidVector {
        id: String,
        expected: usize,
        actual: usize,
    },
    NoInterpreter,
    NoTests,
    UnsupportedRuby(String),
}

impl std::fmt::Display for RubyEvidenceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(reason) => write!(formatter, "could not read Ruby evidence: {reason}"),
            Self::UnsafeEntry(name) => write!(formatter, "unsafe Ruby evidence entry: {name}"),
            Self::InvalidRecord { file, line, reason } => {
                write!(formatter, "invalid Ruby evidence record {file}:{line}: {reason}")
            }
            Self::InvalidTransport { file, reason } => {
                write!(formatter, "invalid Ruby evidence transport {file}: {reason}")
            }
            Self::DroppedRecords { file, count } => write!(
                formatter,
                "Ruby evidence transport {file} exhausted its bounded capacity and dropped {count} record(s)"
            ),
            Self::RunMismatch { expected, actual } => write!(
                formatter,
                "Ruby evidence belongs to run {actual}, expected {expected}"
            ),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported Ruby evidence version {version}")
            }
            Self::UnknownContext { file, line, context } => write!(
                formatter,
                "Ruby evidence {file}:{line} references undeclared context {context}"
            ),
            Self::UnknownObligation(id) => {
                write!(formatter, "Ruby runtime reported an unknown obligation: {id}")
            }
            Self::InvalidVector {
                id,
                expected,
                actual,
            } => write!(
                formatter,
                "Ruby decision {id} reported {actual} condition values, expected {expected}"
            ),
            Self::NoInterpreter => formatter.write_str(
                "no Supercov-hooked Ruby interpreter ran: the test command did not start Ruby 3.3+ with Supercov's RUBYOPT hook (RUBYOPT may be cleared by the command, or the runner is not Ruby)",
            ),
            Self::NoTests => formatter.write_str(
                "the Ruby run produced no test outcomes; Supercov measures Ruby through RSpec, Minitest, test-unit and Cucumber",
            ),
            Self::UnsupportedRuby(version) => write!(
                formatter,
                "Supercov measures Ruby 3.3 or newer; the test command ran Ruby {version}"
            ),
        }
    }
}

impl std::error::Error for RubyEvidenceError {}

fn stable_id(prefix: &str, values: &[&str]) -> String {
    crate::stable_ids::prefixed(prefix, values)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Identity {
    worker: String,
    test: String,
    retry: usize,
    phase: String,
}

type ObservedVectors = BTreeSet<(Vec<Option<bool>>, bool)>;
/// (worker, test, retry) -> [(phase, outcome, xfail)]
type OutcomesByAttempt = BTreeMap<(String, String, usize), Vec<(String, String, bool)>>;
/// (worker, test, retry) -> runner that reported the attempt
type RunnersByAttempt = BTreeMap<(String, String, usize), String>;
/// (worker, test, retry) -> the source file the runner named for the test
type TestFilesByAttempt = BTreeMap<(String, String, usize), String>;
/// (worker, test, retry) -> the tags the runner named for the test
type TestTagsByAttempt = BTreeMap<(String, String, usize), Vec<String>>;
/// (worker, test, retry) -> what the runner says the test does
type TestTitlesByAttempt = BTreeMap<(String, String, usize), String>;
/// A runtime path, project-relative. Ruby reports both forms: a backtrace
/// frame is absolute, while a method defined by a file the interpreter loaded
/// by a relative path keeps that path. A path outside the project names nothing.
fn relative(root: &Path, path: &str) -> Option<String> {
    let candidate = Path::new(path);
    let relative = if candidate.is_absolute() {
        candidate.strip_prefix(root).ok()?
    } else {
        candidate.strip_prefix("./").unwrap_or(candidate)
    };
    let text = relative.to_string_lossy().replace('\\', "/");
    (!text.is_empty() && !text.starts_with("../")).then_some(text)
}

#[derive(Debug, Default)]
struct Observations {
    /// Hits a record named by id.
    hits: BTreeSet<String>,
    /// Hits a record named by number, as places in the evidence's `names`,
    /// repeats included: turned into ids once, when the phase's snapshot is
    /// built.
    numbered: Vec<u32>,
    vectors: BTreeMap<String, ObservedVectors>,
    /// Infection probe outcomes, by site.
    values: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone)]
struct RuntimeLimitation {
    id: String,
    reason: String,
    file: Option<String>,
    obligation: Option<String>,
}

/// Every name the run's processes numbered, each once: a process numbers its
/// own, so one id has another number in each.
#[derive(Debug, Default)]
struct Names {
    places: crate::interned::FastMap<String, u32>,
}

impl Names {
    fn place(&mut self, name: String) -> u32 {
        let next = self.places.len() as u32;
        *self.places.entry(name).or_insert(next)
    }
}

#[derive(Debug, Default)]
struct Evidence {
    names: Names,
    interpreters: usize,
    ruby_versions: BTreeSet<String>,
    per_identity: BTreeMap<Identity, Observations>,
    background: BTreeMap<String, Observations>,
    outcomes: OutcomesByAttempt,
    runners: RunnersByAttempt,
    test_files: TestFilesByAttempt,
    test_tags: TestTagsByAttempt,
    test_titles: TestTitlesByAttempt,
    limitations: Vec<RuntimeLimitation>,
    /// Some process credited a line to the first test that ran it only.
    first_sighting: bool,
    /// Each request a server answered that named no test: its identity, when
    /// it came, where in its process's records, that process's transport, and
    /// its worker.
    requests: Vec<(Identity, i64, usize, String, String)>,
    /// By transport, the browser test attempts a process answered a request
    /// of.
    served_by: BTreeMap<String, BTreeSet<(String, String, usize)>>,
    /// When each of the suite's own test phases started, and in which
    /// process.
    phase_starts: Vec<crate::served_tests::PhaseStart>,
}

fn read_evidence_directory(directory: &Path, run_id: &str) -> Result<Evidence, RubyEvidenceError> {
    let mut evidence = Evidence::default();
    // fault-site: ruby-evidence.read-evidence-directory
    let mut files = match fs::read_dir(directory) {
        Ok(entries) => entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(RubyEvidenceError::Io(error.to_string())),
    };
    files.sort_by_key(|entry| entry.file_name());
    for entry in files {
        // A listed name is one component, never `.` or `..`: it cannot
        // reach outside the directory.
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| RubyEvidenceError::UnsafeEntry("<non-utf8>".into()))?;
        if !name.ends_with(".mmap") {
            return Err(RubyEvidenceError::UnsafeEntry(name));
        }
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        if !metadata.file_type().is_file() {
            return Err(RubyEvidenceError::UnsafeEntry(name));
        }
        let file =
            fs::open(entry.path()).map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        // The file is immutable from Supercov's perspective after the wrapped
        // interpreter has exited. No mutable alias is created while this map
        // is alive.
        let contents =
            crate::fault::io("ruby-evidence-map", std::io::ErrorKind::Other, || unsafe {
                MmapOptions::new().map(&file)
            })
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        read_evidence_file(&name, &contents, run_id, &mut evidence)?;
    }
    Ok(evidence)
}

fn transport_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|value| value.try_into().ok())
        .map(u32::from_le_bytes)
}

fn transport_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    bytes
        .get(offset..offset + 8)
        .and_then(|value| value.try_into().ok())
        .map(u64::from_le_bytes)
}

fn transport_checksum(crc32: bool, payload: &[u8]) -> u32 {
    if crc32 {
        return crc32fast::hash(payload);
    }
    payload.iter().fold(0x811c_9dc5_u32, |value, byte| {
        (value ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

fn align_transport(value: usize) -> Option<usize> {
    value.checked_add(7).map(|value| value & !7)
}

/// A field of a header whose length was checked: it cannot run past it.
fn checked_u32(bytes: &[u8], offset: usize) -> u32 {
    transport_u32(bytes, offset).expect("the header was checked to hold this field")
}

fn checked_u64(bytes: &[u8], offset: usize) -> u64 {
    transport_u64(bytes, offset).expect("the header was checked to hold this field")
}

fn read_evidence_file(
    name: &str,
    contents: &[u8],
    run_id: &str,
    evidence: &mut Evidence,
) -> Result<(), RubyEvidenceError> {
    let invalid_transport = |reason: &str| RubyEvidenceError::InvalidTransport {
        file: name.into(),
        reason: reason.into(),
    };
    if contents.len() < TRANSPORT_HEADER_SIZE
        || contents.get(..8) != Some(TRANSPORT_MAGIC.as_slice())
        || !matches!(
            transport_u32(contents, 8),
            Some(TRANSPORT_VERSION | TRANSPORT_VERSION_FNV)
        )
        || transport_u32(contents, 12) != Some(TRANSPORT_HEADER_SIZE as u32)
    {
        return Err(invalid_transport("header or version does not match"));
    }
    let declared_capacity = checked_u64(contents, 16);
    if declared_capacity < TRANSPORT_HEADER_SIZE as u64 || declared_capacity > contents.len() as u64
    {
        return Err(invalid_transport(
            "declared capacity is outside the mapped file",
        ));
    }
    let dropped = checked_u64(contents, 24);
    if dropped != 0 {
        return Err(RubyEvidenceError::DroppedRecords {
            file: name.into(),
            count: dropped,
        });
    }
    let transport_pid = checked_u64(contents, 32);
    if transport_pid == 0 {
        return Err(invalid_transport("process id is missing"));
    }
    let mut contexts = BTreeMap::<u64, Identity>::new();
    // What each call phase recorded so far, kept until its first assertion
    // marker moves it to the phase's assertion identity.
    let mut before_assertion = BTreeMap::<u64, Observations>::new();
    let mut process_worker: Option<String> = None;
    // The process's id names, by the number its `hits` records use.
    let mut interned = Vec::<String>::new();
    // And where each is in the run's names.
    let mut places = Vec::<u32>::new();
    let mut process_started = false;
    let mut process_reported = false;
    let crc32 = transport_u32(contents, 8) == Some(TRANSPORT_VERSION);
    let mut cursor = TRANSPORT_HEADER_SIZE;
    let mut record_index = 0;
    while cursor + TRANSPORT_RECORD_HEADER_SIZE <= contents.len() {
        let commit = contents[cursor];
        if commit == 0 {
            // Payload bytes can exist after a killed writer, but an absent
            // commit byte makes that frame and every later zeroed frame inert.
            break;
        }
        record_index += 1;
        let line_number = record_index;
        let invalid = |reason: &str| RubyEvidenceError::InvalidRecord {
            file: name.into(),
            line: line_number,
            reason: reason.into(),
        };
        if commit != 1
            || contents[cursor + 1..cursor + 4] != [0, 0, 0]
            || contents[cursor + 12..cursor + 16] != [0, 0, 0, 0]
        {
            return Err(invalid("commit marker or reserved bytes are invalid"));
        }
        let length = checked_u32(contents, cursor + 4) as usize;
        if length == 0 || length > TRANSPORT_MAX_RECORD_SIZE {
            return Err(invalid("payload length is outside the transport bound"));
        }
        let payload_start = cursor + TRANSPORT_RECORD_HEADER_SIZE;
        let payload_end = payload_start
            .checked_add(length)
            .filter(|end| *end <= contents.len())
            .ok_or_else(|| invalid("payload extends past the mapped file"))?;
        let next_cursor = align_transport(payload_end)
            .filter(|end| *end <= contents.len())
            .ok_or_else(|| invalid("aligned frame extends past the mapped file"))?;
        if contents[payload_end..next_cursor]
            .iter()
            .any(|byte| *byte != 0)
        {
            return Err(invalid("frame padding is not zero"));
        }
        let payload = &contents[payload_start..payload_end];
        let expected_checksum = checked_u32(contents, cursor + 8);
        if transport_checksum(crc32, payload) != expected_checksum {
            return Err(invalid("payload checksum does not match"));
        }
        let record: Record =
            serde_json::from_slice(payload).map_err(|error| RubyEvidenceError::InvalidRecord {
                file: name.into(),
                line: line_number,
                reason: error.to_string(),
            })?;
        match record {
            Record::Process {
                v,
                run,
                pid,
                worker,
                ruby,
                lines,
                ..
            } => {
                if lines.as_deref() != Some("exact") {
                    evidence.first_sighting = true;
                }
                if v != RUBY_EVIDENCE_VERSION {
                    return Err(RubyEvidenceError::UnsupportedVersion(v));
                }
                if run != run_id {
                    return Err(RubyEvidenceError::RunMismatch {
                        expected: run_id.into(),
                        actual: run,
                    });
                }
                if pid != transport_pid {
                    return Err(invalid("process record does not match the transport owner"));
                }
                let supported = ruby
                    .split('.')
                    .take(2)
                    .map(|part| part.parse::<u32>().ok())
                    .collect::<Option<Vec<_>>>()
                    .is_some_and(|parts| parts.len() == 2 && (parts[0], parts[1]) >= (3, 3));
                if !supported {
                    return Err(RubyEvidenceError::UnsupportedRuby(ruby));
                }
                evidence.interpreters += 1;
                evidence.ruby_versions.insert(ruby);
                process_started = true;
                process_worker = Some(worker);
            }
            Record::Worker { worker } => process_worker = Some(worker),
            Record::Lines { mode } => {
                if mode != "exact" {
                    evidence.first_sighting = true;
                }
            }
            Record::Phase {
                ctx,
                at,
                worker,
                test,
                retry,
                phase,
            } => {
                if ctx == 0 {
                    return Err(invalid("phase context 0 is reserved for background"));
                }
                if !matches!(phase.as_str(), "setup" | "call" | "teardown") {
                    return Err(invalid("unknown test phase"));
                }
                if test.trim().is_empty() || worker.trim().is_empty() {
                    return Err(invalid("phase identity must name a worker and test"));
                }
                // A request is numbered within its process, which its
                // transport names.
                let worker = if worker == REQUEST_WORKER {
                    format!("{REQUEST_WORKER}:{name}")
                } else {
                    worker
                };
                let identity = Identity {
                    worker,
                    test,
                    retry,
                    phase,
                };
                if identity.worker.starts_with(REQUEST_WORKER) {
                    evidence.requests.push((
                        identity.clone(),
                        at,
                        line_number,
                        name.to_owned(),
                        process_worker.as_deref().unwrap_or("main").to_owned(),
                    ));
                } else {
                    if identity.phase == "call" {
                        before_assertion.insert(ctx, Observations::default());
                    }
                    let attempt = (
                        identity.worker.clone(),
                        identity.test.clone(),
                        identity.retry,
                    );
                    evidence
                        .phase_starts
                        .push((name.to_owned(), line_number, attempt.clone()));
                    evidence
                        .served_by
                        .entry(name.to_owned())
                        .or_default()
                        .insert(attempt);
                }
                contexts.insert(ctx, identity);
            }
            Record::Outcome {
                worker,
                test,
                retry,
                phase,
                outcome,
                xfail,
                runner,
                file,
                tags,
                title,
            } => {
                if !matches!(phase.as_str(), "setup" | "call" | "teardown") {
                    return Err(invalid("unknown test outcome phase"));
                }
                if !matches!(
                    outcome.as_str(),
                    "passed" | "failed" | "skipped" | "rerun" | "error"
                ) {
                    return Err(invalid("unknown test outcome"));
                }
                if !matches!(
                    runner.as_str(),
                    RSPEC_RUNNER | MINITEST_RUNNER | TEST_UNIT_RUNNER | CUCUMBER_RUNNER
                ) {
                    return Err(invalid("unknown Ruby test runner"));
                }
                let key = (worker, test, retry);
                if let Some(previous) = evidence.runners.get(&key)
                    && previous != &runner
                {
                    return Err(invalid("one attempt was reported by two runners"));
                }
                evidence.runners.insert(key.clone(), runner);
                if let Some(file) = file.filter(|path| !path.is_empty()) {
                    evidence.test_files.entry(key.clone()).or_insert(file);
                }
                if let Some(title) = title.filter(|title| !title.is_empty()) {
                    evidence.test_titles.entry(key.clone()).or_insert(title);
                }
                tags.into_iter().for_each(|tag| {
                    let known = evidence.test_tags.entry(key.clone()).or_default();
                    if !known.contains(&tag) {
                        known.push(tag);
                    }
                });
                fold_outcome(
                    evidence.outcomes.entry(key).or_default(),
                    phase,
                    outcome,
                    xfail,
                );
            }
            Record::Hit { ctx, id } => {
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before.hits.insert(id.clone());
                }
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .hits
                .insert(id);
            }
            Record::Ids { first, names } => {
                if first != interned.len() {
                    return Err(invalid("id names must continue where the last ones ended"));
                }
                places.extend(names.iter().map(|name| evidence.names.place(name.clone())));
                interned.extend(names);
            }
            Record::Hits { ctx, n } => {
                let hits = n
                    .iter()
                    .map(|&number| places.get(number).copied())
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| invalid("hit number has no name"))?;
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before.numbered.extend(&hits);
                }
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .numbered
                .extend(hits);
            }
            Record::Dec { ctx, id, v, o } => {
                let (values, outcome) =
                    crate::python_evidence::decision_vector(&v, o).map_err(invalid)?;
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before
                        .vectors
                        .entry(id.clone())
                        .or_default()
                        .insert((values.clone(), outcome));
                }
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .vectors
                .entry(id)
                .or_default()
                .insert((values, outcome));
            }
            Record::Cmps { ctx, n, o } => {
                if n.len() != o.len() {
                    return Err(invalid("value numbers and outcomes differ in length"));
                }
                let mut outcomes = Vec::new();
                for (&number, &bits) in n.iter().zip(&o) {
                    let id = interned
                        .get(number)
                        .ok_or_else(|| invalid("value number has no name"))?;
                    for (bit, outcome) in [(1, "same"), (2, "differs"), (4, "unknown")] {
                        if bits & bit != 0 {
                            outcomes.push((id.clone(), outcome.to_owned()));
                        }
                    }
                }
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    for (id, outcome) in &outcomes {
                        before
                            .values
                            .entry(id.clone())
                            .or_default()
                            .insert(outcome.clone());
                    }
                }
                let values = &mut observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .values;
                for (id, outcome) in outcomes {
                    values.entry(id).or_default().insert(outcome);
                }
            }
            Record::Assert { ctx } => {
                // Only the first marker of a call phase moves anything; a
                // later one, or one outside a call phase, is inert.
                if let Some(before) = before_assertion.remove(&ctx) {
                    // A call phase's context is known from its phase record.
                    let identity = &contexts[&ctx];
                    let asserted = evidence
                        .per_identity
                        .entry(Identity {
                            phase: "assertion".into(),
                            ..identity.clone()
                        })
                        .or_default();
                    asserted.hits.extend(before.hits);
                    asserted.numbered.extend(before.numbered);
                    for (id, vectors) in before.vectors {
                        asserted.vectors.entry(id).or_default().extend(vectors);
                    }
                    for (id, outcomes) in before.values {
                        asserted.values.entry(id).or_default().extend(outcomes);
                    }
                }
            }
            Record::Limitation {
                id,
                reason,
                file,
                obligation,
            } => evidence.limitations.push(RuntimeLimitation {
                id,
                reason,
                file,
                obligation,
            }),
            Record::Exit { .. } => process_reported = true,
        }
        cursor = next_cursor;
    }
    // Ruby reads Coverage's own result in the `at_exit` that writes this
    // record, so a process that never wrote one -- killed with a signal it
    // could not catch, or left through `exit!` -- took everything it had
    // observed since its last test boundary with it. Nothing outside that
    // process can recover the counters or say which lines they were, so the
    // run declares the gap instead of reporting those lines as merely
    // uncovered. A declared limitation blocks completeness, which is the
    // honest answer: coverage measured here is a floor, not a total.
    if process_started && !process_reported {
        evidence.limitations.push(RuntimeLimitation {
            id: "ruby-process-did-not-report".into(),
            reason: format!(
                "an interpreter process (pid {transport_pid}) ended without reporting, so line, branch and method observations it made after its last test boundary are missing; a process killed with SIGKILL, or one that left through exit!, cannot flush them"
            ),
            file: None,
            obligation: None,
        });
    }
    Ok(())
}

fn observations<'a>(
    evidence: &'a mut Evidence,
    contexts: &BTreeMap<u64, Identity>,
    process_worker: Option<&str>,
    context: u64,
    file: &str,
    line: usize,
) -> Result<&'a mut Observations, RubyEvidenceError> {
    if context == 0 {
        return Ok(evidence
            .background
            .entry(process_worker.unwrap_or("main").to_owned())
            .or_default());
    }
    let identity = contexts
        .get(&context)
        .ok_or(RubyEvidenceError::UnknownContext {
            file: file.into(),
            line,
            context,
        })?;
    // Asked once per record: the identity is copied only for its first.
    if !evidence.per_identity.contains_key(identity) {
        evidence
            .per_identity
            .insert(identity.clone(), Observations::default());
    }
    Ok(evidence
        .per_identity
        .get_mut(identity)
        .expect("inserted above when absent"))
}

pub fn ruby_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "ruby".into(),
        variant: "ruby-owned-coverage".into(),
        name: "ruby-coverage-probes-v1".into(),
        completeness_meaning: "Every statement, method, decision vector, loop, short-circuit, case and rescue obligation Supercov derived from the source was observed through Ruby's Coverage module or a load-time probe with exact test identity; the declared limitations remain separate.".into(),
        measured: vec![
            "executable statements proven by Ruby's line coverage, or a probe when a line holds several".into(),
            "method definitions entered (Ruby's method coverage)".into(),
            "if/unless/elsif/ternary/while/until decisions with masking MC/DC vectors from operand probes".into(),
            "while, until, for and iterator-block (each, map, times, ...) zero-versus-entered iteration".into(),
            "&&, ||, ||= and &&= short-circuit alternatives".into(),
            "case/when and case/in clause selection, safe navigation".into(),
            "begin/rescue completion, handler selection and exception propagation".into(),
            "RSpec, Minitest, test-unit and Cucumber worker, test and setup/call/teardown phase identity".into(),
            "evidence a test recorded before its first assertion, linked to that assertion when the test passes".into(),
        ],
        not_measured: vec![
            "blocks and lambdas as function entry points (they are statements inside their methods)".into(),
            "blocks passed by reference (map(&:to_s)) as loops: they have no block body to observe".into(),
            "line, branch and method observations made while test phases overlapped in threads (attributed to the run; probe observations stay per test)".into(),
            "causal linkage to individual actions, or to any assertion after a test's first".into(),
            "code compiled from strings at runtime (eval, instance_eval with strings)".into(),
            "child coverage outside Process.spawn, Kernel#spawn, Kernel#system and fork".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

fn phase_id(run: &str, identity: &Identity) -> String {
    stable_id(
        "ruby-phase",
        &[
            run,
            &identity.worker,
            &identity.test,
            &identity.retry.to_string(),
            &identity.phase,
        ],
    )
}

fn scope(run: &str, worker: &str, test: &str, retry: usize) -> ExecutionScope {
    ExecutionScope {
        version: 1,
        run_id: run.into(),
        worker_id: worker.into(),
        test_id: test.into(),
        test_key: stable_id("ruby-test", &[worker, test]),
        retry,
        attempt_id: stable_id("ruby-attempt", &[run, worker, test, &retry.to_string()]),
    }
}

struct ManifestIndex<'a> {
    // Looked up once per hit and vector of every phase: hashed, not ordered.
    points: rustc_hash::FxHashSet<&'a str>,
    alternatives: rustc_hash::FxHashSet<&'a str>,
    decisions: rustc_hash::FxHashMap<&'a str, &'a DecisionMeta>,
    lines: BTreeMap<&'a str, (String, usize)>,
    sources: BTreeMap<&'a str, &'a str>,
}

impl<'a> ManifestIndex<'a> {
    fn new(manifest: &'a CoverageManifest) -> Self {
        let mut lines = BTreeMap::new();
        let mut sources = BTreeMap::new();
        for point in &manifest.points {
            lines.insert(point.id.as_str(), (point.file.clone(), point.line));
            sources.insert(point.id.as_str(), point.source.as_str());
        }
        for decision in &manifest.decisions {
            lines.insert(decision.id.as_str(), (decision.file.clone(), decision.line));
            sources.insert(decision.id.as_str(), decision.source.as_str());
        }
        for branch in &manifest.branches {
            lines.insert(branch.id.as_str(), (branch.file.clone(), branch.line));
            sources.insert(branch.id.as_str(), branch.source.as_str());
        }
        Self {
            points: manifest
                .points
                .iter()
                .map(|point| point.id.as_str())
                .collect(),
            alternatives: manifest
                .branches
                .iter()
                .flat_map(|branch| branch.alternatives.iter().map(|alt| alt.id.as_str()))
                .collect(),
            decisions: manifest
                .decisions
                .iter()
                .map(|decision| (decision.id.as_str(), decision))
                .collect(),
            lines,
            sources,
        }
    }

    /// Whether an id is one a hit can name.
    fn known(&self, id: &str) -> bool {
        self.points.contains(id) || self.alternatives.contains(id)
    }
}

/// The run's names in order, worked out once for every phase: the phases name
/// the same few thousand over and over.
struct OrderedNames<'a> {
    /// Each name's rank, by its place in `Names`.
    ranks: Vec<u32>,
    /// By rank, the name and whether the manifest has it.
    names: Vec<(&'a str, bool)>,
}

impl<'a> OrderedNames<'a> {
    fn new(index: &ManifestIndex<'_>, names: &'a Names) -> Self {
        let mut ordered = names
            .places
            .iter()
            .map(|(name, place)| (name.as_str(), *place))
            .collect::<Vec<_>>();
        ordered.sort_unstable();
        let mut ranks = vec![0; ordered.len()];
        for (rank, (_, place)) in ordered.iter().enumerate() {
            ranks[*place as usize] = rank as u32;
        }
        Self {
            ranks,
            names: ordered
                .into_iter()
                .map(|(name, _)| (name, index.known(name)))
                .collect(),
        }
    }
}

fn snapshot(
    index: &ManifestIndex<'_>,
    names: &OrderedNames<'_>,
    observations: &Observations,
    phase: &str,
) -> Result<RuntimeSnapshot, RubyEvidenceError> {
    let mut ranks = observations
        .numbered
        .iter()
        .map(|place| names.ranks[*place as usize])
        .collect::<Vec<_>>();
    ranks.sort_unstable();
    ranks.dedup();
    let mut hits = ranks
        .iter()
        .map(|rank| names.names[*rank as usize])
        .collect::<Vec<_>>();
    if !observations.hits.is_empty() {
        hits.extend(
            observations
                .hits
                .iter()
                .map(|id| (id.as_str(), index.known(id))),
        );
        hits.sort_unstable();
        hits.dedup();
    }
    if let Some((unknown, _)) = hits.iter().find(|(_, known)| !known) {
        return Err(RubyEvidenceError::UnknownObligation((*unknown).to_owned()));
    }
    let mut decisions = Vec::new();
    for (id, vectors) in &observations.vectors {
        let Some(meta) = index.decisions.get(id.as_str()) else {
            return Err(RubyEvidenceError::UnknownObligation(id.clone()));
        };
        let mut observed = Vec::new();
        // A decision is observed with a vector at least.
        vectors.iter().try_for_each(|(values, outcome)| {
            if values.len() != meta.conditions.len() {
                return Err(RubyEvidenceError::InvalidVector {
                    id: id.clone(),
                    expected: meta.conditions.len(),
                    actual: values.len(),
                });
            }
            observed.push(McdcVector {
                values: values.clone(),
                outcome: *outcome,
            });
            Ok(())
        })?;
        decisions.push(DecisionSnapshot {
            id: meta.id.clone(),
            vectors: observed,
        });
    }
    let comparisons = observations
        .values
        .iter()
        .map(
            |(id, outcomes)| crate::coverage_report::ComparisonSnapshot {
                id: id.clone(),
                outcomes: outcomes.iter().cloned().collect(),
            },
        )
        .collect();
    // One snapshot per phase: everything in it is that phase's, which the
    // snapshot says once rather than with an event per hit and vector, as on
    // the Python path. On liquid those events were most of each test's
    // record.
    Ok(RuntimeSnapshot {
        decisions,
        hits: hits.into_iter().map(|(id, _)| id.to_owned()).collect(),
        events: Vec::new(),
        logicals: Vec::new(),
        comparisons,
        phase_id: Some(phase.into()),
    })
}

/// One phase, however many times its runner reported it, as on the Python
/// path: a phase id is derived from an identity with no room for a repeat, so
/// a second report of one phase duplicated an id and the run was refused
/// whole. No Ruby runner reports twice today -- RSpec identifies an example by
/// position, Minitest and test-unit by class and method, Cucumber by line --
/// but losing a whole run is too much to leave resting on that.
fn fold_outcome(
    outcomes: &mut Vec<(String, String, bool)>,
    phase: String,
    outcome: String,
    xfail: bool,
) {
    let Some(reported) = outcomes.iter_mut().find(|(name, _, _)| *name == phase) else {
        outcomes.push((phase, outcome, xfail));
        return;
    };
    if outcome_severity(&outcome) > outcome_severity(&reported.1) {
        reported.1 = outcome;
    }
    reported.2 |= xfail;
}

/// The order `attempt_status` reads outcomes in, as one value.
fn outcome_severity(outcome: &str) -> u8 {
    match outcome {
        "failed" | "rerun" | "error" => 2,
        "skipped" => 1,
        _ => 0,
    }
}

fn attempt_status(outcomes: &[(String, String, bool)]) -> String {
    if outcomes
        .iter()
        .any(|(_, outcome, _)| matches!(outcome.as_str(), "failed" | "rerun" | "error"))
    {
        "failed"
    } else if outcomes.iter().any(|(_, outcome, _)| outcome == "skipped") {
        "skipped"
    } else {
        "passed"
    }
    .into()
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubyFrontendRun {
    pub declaration: FrontendRunDeclaration,
    pub request: CoverageReportRequest,
    pub tests: usize,
    pub interpreters: usize,
    pub ruby_versions: Vec<String>,
}

impl RubyFrontendRun {
    pub fn archive_entries(&self) -> Vec<EvidenceArchiveEntry> {
        let model = PersistedCoverageModel::from_declaration(
            self.request
                .coverage_model
                .as_ref()
                .expect("Ruby frontend always declares a coverage model"),
        )
        .expect("Ruby coverage model is contract-valid");
        let mut entries = vec![
            EvidenceArchiveEntry {
                path: "coverage-model.json".into(),
                contents: serde_json::to_vec(&model).expect("plain data serializes"),
            },
            EvidenceArchiveEntry {
                path: "frontend.json".into(),
                contents: serde_json::to_vec(&self.declaration).expect("plain data serializes"),
            },
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&self.request.manifest)
                    .expect("plain data serializes"),
            },
        ];
        entries.extend(crate::evidence_archive::test_result_entries(
            &self.request.manifest,
            &self.request.raw_results,
        ));
        entries
    }
}

/// Join the runtime's evidence directory with the ahead-of-run manifest into
/// a protocol-conformant frontend run.
pub fn build_ruby_frontend_run(
    manifest: &CoverageManifest,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
) -> Result<RubyFrontendRun, RubyEvidenceError> {
    let mut evidence = read_evidence_directory(evidence_directory, run_id)?;
    // A server the suite runs in its own process -- Capybara's Puma under a
    // Rails system test -- numbers the requests no test named: each is the
    // suite's test running then in that process, if only one was.
    let order = crate::served_tests::InProcess::new(&evidence.phase_starts);
    let by_time = credit_requests_by_time(&mut evidence, |_, transport, _, seq| {
        order.owner(transport, seq).cloned()
    });
    let mut run = build_from_evidence(
        evidence,
        manifest,
        run_id,
        generated_at,
        test_exit_code,
        root,
    )?;
    // `build_from_evidence` refuses a run with no test outcome.
    run.request.raw_results.iter_mut().for_each(|raw| {
        let Some(scope) = &raw.scope else { return };
        let key = (
            scope.worker_id.clone(),
            scope.test_id.clone(),
            raw.retry.unwrap_or(0),
        );
        // Partial, where one-shot lines made it so, already claims less.
        if by_time.contains(&key) && raw.attribution == crate::coverage_report::ATTRIBUTION_EXACT {
            raw.attribution = crate::coverage_report::ATTRIBUTION_BY_TIME.into();
        }
    });
    Ok(run)
}

/// The Ruby run of a server a browser suite drove: the server's evidence,
/// with each browser test's outcome as its runner reported it, under the
/// names that runner gave them.
pub fn build_ruby_server_run(
    manifest: &CoverageManifest,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
    served: &[ServedTest],
) -> Result<RubyFrontendRun, RubyEvidenceError> {
    let mut evidence = read_evidence_directory(evidence_directory, run_id)?;
    let mut by_attempt = BTreeMap::new();
    // The caller publishes no server run when no browser test reported.
    served.iter().for_each(|test| {
        let key = (test.worker.clone(), test.test_id.clone(), test.retry);
        let outcome = match test.status.as_str() {
            "passed" => "passed",
            "skipped" => "skipped",
            _ => "failed",
        };
        evidence.outcomes.entry(key.clone()).or_default().push((
            "call".into(),
            outcome.into(),
            test.expected_status == "failed",
        ));
        evidence
            .runners
            .insert(key.clone(), test.provenance.runner.clone());
        by_attempt.insert(key, test);
    });
    let by_time = credit_requests_by_time(&mut evidence, |evidence, transport, at, _| {
        crate::served_tests::owner(served, evidence.served_by.get(transport), at)
            .map(|test| (test.worker.clone(), test.test_id.clone(), test.retry))
    });
    let mut run = build_from_evidence(
        evidence,
        manifest,
        run_id,
        generated_at,
        test_exit_code,
        root,
    )?;
    // A run with no test outcome is refused before this.
    run.request.raw_results.iter_mut().for_each(|raw| {
        let Some(test) = raw.scope.as_ref().and_then(|scope| {
            by_attempt.get(&(
                scope.worker_id.clone(),
                raw.test.clone(),
                raw.retry.unwrap_or(0),
            ))
        }) else {
            return;
        };
        raw.test = test.name.clone();
        raw.title = Some(test.title.clone());
        raw.test_file = Some(test.file.clone());
        raw.status = Some(test.status.clone());
        raw.expected_status = Some(test.expected_status.clone());
        raw.provenance = test.provenance.clone();
        // Partial, where one-shot lines made it so, already claims less.
        if by_time.contains(&(test.worker.clone(), test.test_id.clone(), test.retry))
            && raw.attribution == crate::coverage_report::ATTRIBUTION_EXACT
        {
            raw.attribution = crate::coverage_report::ATTRIBUTION_BY_TIME.into();
        }
    });
    run.tests = run
        .request
        .raw_results
        .iter()
        .filter(|raw| raw.role == "test")
        .map(|raw| raw.test.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    Ok(run)
}

/// Give each request that named no test to the test attempt `owner` names
/// for it -- from its transport, when it came and where in its process's
/// records -- or, where none, to its process's background. Returns the
/// attempts credited so.
fn credit_requests_by_time(
    evidence: &mut Evidence,
    owner: impl Fn(&Evidence, &str, i64, usize) -> Option<(String, String, usize)>,
) -> BTreeSet<(String, String, usize)> {
    let requests = std::mem::take(&mut evidence.requests);
    let owners = requests
        .iter()
        .map(|(_, at, seq, transport, _)| owner(evidence, transport, *at, *seq))
        .collect::<Vec<_>>();
    let mut credited = BTreeSet::new();
    for ((identity, _, _, _, process_worker), owner) in requests.into_iter().zip(owners) {
        let Some(observations) = evidence.per_identity.remove(&identity) else {
            continue;
        };
        let into = match owner {
            Some((worker, test, retry)) => {
                credited.insert((worker.clone(), test.clone(), retry));
                evidence
                    .per_identity
                    .entry(Identity {
                        worker,
                        test,
                        retry,
                        phase: "call".into(),
                    })
                    .or_default()
            }
            None => evidence.background.entry(process_worker).or_default(),
        };
        into.hits.extend(observations.hits);
        into.numbered.extend(observations.numbered);
        for (id, vectors) in observations.vectors {
            into.vectors.entry(id).or_default().extend(vectors);
        }
        for (id, outcomes) in observations.values {
            into.values.entry(id).or_default().extend(outcomes);
        }
    }
    credited
}

fn build_from_evidence(
    evidence: Evidence,
    manifest: &CoverageManifest,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
) -> Result<RubyFrontendRun, RubyEvidenceError> {
    if evidence.interpreters == 0 {
        return Err(RubyEvidenceError::NoInterpreter);
    }
    if evidence.outcomes.is_empty() {
        return Err(RubyEvidenceError::NoTests);
    }
    let Evidence {
        interpreters,
        ruby_versions,
        per_identity,
        background,
        outcomes,
        runners,
        test_files,
        test_tags,
        test_titles,
        limitations,
        first_sighting,
        names,
        ..
    } = evidence;
    let attribution = if first_sighting {
        crate::coverage_report::ATTRIBUTION_PARTIAL
    } else {
        crate::coverage_report::ATTRIBUTION_EXACT
    };
    let mut manifest = manifest.clone();
    let index = ManifestIndex::new(&manifest);
    let names = OrderedNames::new(&index, &names);

    let mut raw_results = Vec::new();
    let mut observed_runners = BTreeSet::new();
    let mut identities_by_attempt =
        BTreeMap::<(String, String, usize), Vec<(&Identity, &Observations)>>::new();
    for (identity, observations) in &per_identity {
        identities_by_attempt
            .entry((
                identity.worker.clone(),
                identity.test.clone(),
                identity.retry,
            ))
            .or_default()
            .push((identity, observations));
    }
    // Each phase's snapshot stands alone: built side by side, taken in the
    // order below, and any error raised where the phase is reached.
    let phases_observed = per_identity.iter().collect::<Vec<_>>();
    let mut snapshots = phases_observed
        .iter()
        .map(|(identity, _)| *identity)
        .zip(crate::threads::parallel_map(
            &phases_observed,
            |(identity, observations)| {
                snapshot(&index, &names, observations, &phase_id(run_id, identity))
            },
        ))
        .collect::<BTreeMap<_, _>>();
    let mut take = |identity: &Identity| {
        snapshots
            .remove(identity)
            .expect("each phase's snapshot is taken once")
    };
    outcomes
        .into_iter()
        .try_for_each(|((worker, test, retry), mut outcomes)| {
            let runner = runners
                .get(&(worker.clone(), test.clone(), retry))
                .cloned()
                .unwrap_or_else(default_runner);
            let attempt_identities = identities_by_attempt
                .remove(&(worker.clone(), test.clone(), retry))
                .unwrap_or_default();
            observed_runners.insert(runner.clone());
            outcomes.sort_by_key(|(phase, _, _)| match phase.as_str() {
                "setup" => 0,
                "call" => 1,
                _ => 2,
            });
            let mut phases = Vec::new();
            let mut runtime = Vec::new();
            let mut observed_phases = BTreeSet::new();
            outcomes.iter().enumerate().try_for_each(
                |(position, (phase_name, outcome, xfail))| {
                    observed_phases.insert(phase_name.clone());
                    let identity = Identity {
                        worker: worker.clone(),
                        test: test.clone(),
                        retry,
                        phase: phase_name.clone(),
                    };
                    let id = phase_id(run_id, &identity);
                    phases.push(CoveragePhase {
                        id: id.clone(),
                        kind: match phase_name.as_str() {
                            "call" => "test",
                            value => value,
                        }
                        .into(),
                        operation: format!("{runner} {phase_name}"),
                        source: Some(test.clone()),
                        caused_by_phase_id: None,
                        started_at_ms: position as i64 * 2 + 1,
                        ended_at_ms: Some(position as i64 * 2 + 2),
                        status: Some(match outcome.as_str() {
                            "rerun" | "error" => "failed".into(),
                            value => value.into(),
                        }),
                        error: None,
                    });
                    if let Some((observed, _)) = attempt_identities
                        .iter()
                        .find(|(candidate, _)| candidate.phase == phase_name.as_str())
                    {
                        runtime.push(take(observed)?);
                    }
                    if phase_name != "call" {
                        return Ok(());
                    }
                    // What the test recorded before its first assertion is that
                    // assertion's evidence, linked when the phase passed outright:
                    // a failed, skipped or expected-to-fail phase witnessed nothing.
                    if let Some((identity, _)) = attempt_identities
                        .iter()
                        .find(|(candidate, _)| candidate.phase == "assertion")
                    {
                        observed_phases.insert("assertion".to_owned());
                        let id = phase_id(run_id, identity);
                        phases.push(CoveragePhase {
                            id: id.clone(),
                            kind: "assertion".into(),
                            operation: format!("{runner} assertion"),
                            source: Some(test.clone()),
                            caused_by_phase_id: None,
                            started_at_ms: position as i64 * 2 + 1,
                            ended_at_ms: Some(position as i64 * 2 + 2),
                            status: Some(
                                if outcome == "passed" && !*xfail {
                                    "passed"
                                } else {
                                    "failed"
                                }
                                .into(),
                            ),
                            error: None,
                        });
                        // Its hits are part of its call phase's, read above.
                        runtime.push(take(identity).expect("read with its call phase"));
                    }
                    Ok::<(), RubyEvidenceError>(())
                },
            )?;
            // A phase the runtime entered but the runner never reported (the worker
            // died inside it) is a failed phase with its evidence kept.
            for (identity, _) in attempt_identities {
                if !observed_phases.contains(&identity.phase) {
                    let id = phase_id(run_id, identity);
                    phases.push(CoveragePhase {
                        id: id.clone(),
                        kind: match identity.phase.as_str() {
                            "call" => "test",
                            value => value,
                        }
                        .into(),
                        operation: format!("{runner} {}", identity.phase),
                        source: Some(test.clone()),
                        caused_by_phase_id: None,
                        started_at_ms: phases.len() as i64 * 2 + 1,
                        ended_at_ms: None,
                        status: Some("failed".into()),
                        error: Some("the phase started but the runner reported no outcome".into()),
                    });
                    runtime.push(take(identity)?);
                }
            }
            let status = if phases.iter().any(|phase| phase.error.is_some()) {
                "failed".into()
            } else {
                attempt_status(&outcomes)
            };
            let test_file = test_files
                .get(&(worker.clone(), test.clone(), retry))
                .and_then(|path| relative(root, path))
                .or_else(|| test.split("::").next().map(str::to_owned));
            raw_results.push(RawTestResult {
                duration_ms: None,
                span: None,
                test_id: Some(test.clone()),
                scope: Some(scope(run_id, &worker, &test, retry)),
                test: test.clone(),
                // What the runner named, as the project names it. A runner
                // identity is not a path, so the old derivation stays only as a
                // fallback for an adapter that cannot name the file.
                test_file: test_file.clone(),
                title: test_titles
                    .get(&(worker.clone(), test.clone(), retry))
                    .cloned()
                    .or_else(|| test.rsplit("::").next().map(str::to_owned)),
                retry: Some(retry),
                status: Some(status),
                expected_status: Some(
                    if outcomes.iter().any(|(_, _, xfail)| *xfail) {
                        "failed"
                    } else {
                        "passed"
                    }
                    .into(),
                ),
                flaky: false,
                provenance: {
                    let tags = test_tags
                        .get(&(worker.clone(), test.clone(), retry))
                        .cloned()
                        .unwrap_or_default();
                    TestProvenance {
                        runner: runner.clone(),
                        kind: crate::test_kind::with_tags(test_file.as_deref(), &tags).into(),
                        project: None,
                        source: RUBY_FRONTEND_VERSION.into(),
                        tags,
                    }
                },
                role: "test".into(),
                // Ruby 3.3+ probes every statement, so what a test is recorded as
                // reaching is all of it. Unprobed lines come from Coverage's one-shot
                // lines, which report a line the first time it executes in the
                // process and never again: the first test to reach a line is
                // credited with it, and a test's hits are a lower bound.
                attribution: attribution.into(),
                phases,
                runtime,
                browser: Vec::new(),
                server: Vec::new(),
            });
            Ok::<(), RubyEvidenceError>(())
        })?;
    // Phases with observations whose test never produced any outcome at all
    // (for example a worker killed during its first phase).
    let default_observed = observed_runners
        .iter()
        .next()
        .cloned()
        .unwrap_or_else(default_runner);
    for ((worker, test, retry), identities) in identities_by_attempt {
        let runner = default_observed.clone();
        let mut phases = Vec::new();
        let mut runtime = Vec::new();
        identities
            .iter()
            .enumerate()
            .try_for_each(|(position, (identity, _))| {
                let id = phase_id(run_id, identity);
                phases.push(CoveragePhase {
                    id: id.clone(),
                    kind: match identity.phase.as_str() {
                        "call" => "test",
                        value => value,
                    }
                    .into(),
                    operation: format!("{runner} {}", identity.phase),
                    source: Some(test.clone()),
                    caused_by_phase_id: None,
                    started_at_ms: position as i64 * 2 + 1,
                    ended_at_ms: None,
                    status: Some("failed".into()),
                    error: Some("the phase started but the runner reported no outcome".into()),
                });
                runtime.push(take(identity)?);
                Ok::<(), RubyEvidenceError>(())
            })?;
        // Only an outcome names a test's file, and this test reported none.
        let test_file = test.split("::").next().map(str::to_owned);
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(test.clone()),
            scope: Some(scope(run_id, &worker, &test, retry)),
            test: test.clone(),
            // What the runner named, as the project names it. A runner
            // identity is not a path, so the old derivation stays only as a
            // fallback for an adapter that cannot name the file.
            test_file: test_file.clone(),
            title: test_titles
                .get(&(worker.clone(), test.clone(), retry))
                .cloned()
                .or_else(|| test.rsplit("::").next().map(str::to_owned)),
            retry: Some(retry),
            status: Some("failed".into()),
            expected_status: Some("passed".into()),
            flaky: false,
            provenance: {
                let tags = test_tags
                    .get(&(worker.clone(), test.clone(), retry))
                    .cloned()
                    .unwrap_or_default();
                TestProvenance {
                    runner: runner.clone(),
                    kind: crate::test_kind::with_tags(test_file.as_deref(), &tags).into(),
                    project: None,
                    source: RUBY_FRONTEND_VERSION.into(),
                    tags,
                }
            },
            role: "test".into(),
            // Ruby 3.3+ probes every statement, so what a test is recorded as
            // reaching is all of it. Unprobed lines come from Coverage's one-shot
            // lines, which report a line the first time it executes in the
            // process and never again: the first test to reach a line is
            // credited with it, and a test's hits are a lower bound.
            attribution: attribution.into(),
            phases,
            runtime,
            browser: Vec::new(),
            server: Vec::new(),
        });
    }
    for (worker, observations) in &background {
        if observations.hits.is_empty()
            && observations.numbered.is_empty()
            && observations.vectors.is_empty()
            && observations.values.is_empty()
        {
            continue;
        }
        let test = format!("__supercov_background__:{worker}");
        let identity = Identity {
            worker: worker.clone(),
            test: test.clone(),
            retry: 0,
            phase: "background".into(),
        };
        let phase = phase_id(run_id, &identity);
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(test.clone()),
            scope: Some(scope(run_id, worker, &test, 0)),
            test: "Ruby load and background execution".into(),
            test_file: None,
            title: None,
            retry: Some(0),
            status: Some("unknown".into()),
            expected_status: None,
            flaky: false,
            provenance: TestProvenance {
                runner: default_observed.clone(),
                kind: "background".into(),
                project: None,
                source: RUBY_FRONTEND_VERSION.into(),
                tags: Vec::new(),
            },
            role: "background".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: vec![CoveragePhase {
                id: phase.clone(),
                kind: "background".into(),
                operation: "Ruby load background".into(),
                source: None,
                caused_by_phase_id: None,
                started_at_ms: 0,
                ended_at_ms: Some(0),
                status: Some("passed".into()),
                error: None,
            }],
            runtime: vec![snapshot(&index, &names, observations, &phase)?],
            browser: Vec::new(),
            server: Vec::new(),
        });
    }

    // Runtime-detected limitations: obligations the runtime could not map
    // become unmeasured, and every limitation ID joins the manifest so the
    // declaration and manifest agree.
    let mut limitation_ids = manifest
        .limitations
        .iter()
        .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let mut unmeasured = manifest.unmeasured.iter().cloned().collect::<BTreeSet<_>>();
    let mut new_limitations = Vec::new();
    for limitation in &limitations {
        if let Some(obligation) = &limitation.obligation {
            if !index.lines.contains_key(obligation.as_str()) {
                return Err(RubyEvidenceError::UnknownObligation(obligation.clone()));
            }
            unmeasured.insert(obligation.clone());
        } else if let Some(file) = &limitation.file {
            // A code-object mapping failure or missing debug ranges prevents
            // every obligation in that source file from being observed. Mark
            // the whole file unmeasured instead of presenting its denominator
            // as ordinary uncovered code.
            unmeasured.extend(
                index
                    .lines
                    .iter()
                    .filter(|(_, (obligation_file, _))| obligation_file == file)
                    .map(|(id, _)| (*id).to_owned()),
            );
        }
        if limitation_ids.insert(limitation.id.clone()) {
            let (file, line) = limitation
                .obligation
                .as_deref()
                .and_then(|id| index.lines.get(id).cloned())
                .unwrap_or_else(|| {
                    (
                        limitation.file.clone().unwrap_or_else(|| {
                            manifest
                                .points
                                .first()
                                .map_or(".".into(), |point| point.file.clone())
                        }),
                        1,
                    )
                });
            let source = limitation
                .obligation
                .as_deref()
                .and_then(|id| index.sources.get(id))
                .map(|source| source.lines().next().unwrap_or_default().to_owned())
                .unwrap_or_default();
            new_limitations.push(json!({
                "id": limitation.id,
                "kind": "semantic-safety",
                "file": file,
                "line": line,
                "column": 0,
                "source": source,
                "reason": limitation.reason
            }));
        }
    }
    manifest.limitations.extend(new_limitations);
    manifest.unmeasured = unmeasured.into_iter().collect();
    let structural_limitations = limitation_ids.into_iter().collect::<Vec<_>>();

    // Retries are separate raw results so their coverage remains attempt
    // exact, but the public lifecycle diagnostic reports logical tests rather
    // than inflating the count when a flaky test is rerun.
    let tests = raw_results
        .iter()
        .filter(|raw| raw.role == "test")
        .map(|raw| raw.test.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    Ok(RubyFrontendRun {
        declaration: FrontendRunDeclaration {
            protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
            frontend_id: "ruby".into(),
            frontend_version: RUBY_FRONTEND_VERSION.into(),
            language: "ruby".into(),
            structural_source: StructuralSource::OwnedProbes,
            runners: observed_runners
                .iter()
                .map(|runner| FrontendRunnerDeclaration {
                    runner: runner.clone(),
                    execution_model: ExecutionModel::SerialInProcess,
                    attribution: FrontendAttribution {
                        run: AttributionPrecision::Exact,
                        worker: AttributionPrecision::Exact,
                        test: AttributionPrecision::Exact,
                        retry: AttributionPrecision::Exact,
                        phase: AttributionPrecision::Exact,
                        action: AttributionPrecision::Unavailable,
                        // A server sees a browser test's requests, never
                        // its assertions, which run in the browser runner.
                        assertion: if ruby_runner(runner) {
                            AttributionPrecision::Exact
                        } else {
                            AttributionPrecision::Unavailable
                        },
                    },
                    limitations: vec![if ruby_runner(runner) {
                        FrontendLimitation {
                            id: format!("ruby-{runner}-action-linkage"),
                            scopes: vec![FrontendLimitationScope::Action],
                            reason: format!("{runner} exposes no general action lifecycle"),
                        }
                    } else {
                        FrontendLimitation {
                            id: format!("ruby-server-{runner}-linkage"),
                            scopes: vec![
                                FrontendLimitationScope::Action,
                                FrontendLimitationScope::Assertion,
                            ],
                            reason: format!(
                                "the server sees each {runner} test's requests, not its actions or assertions"
                            ),
                        }
                    }]
                    .into_iter()
                    // Declared because the declaration is what a reader checks
                    // a number against. Where lines come from Ruby's one-shot
                    // Coverage (a file loaded without probes, a Ractor block),
                    // a line is reported the first time it executes in the
                    // process and never again: what a test is credited with is
                    // its own; what it is not credited with is not evidence it
                    // did not run.
                    .chain(first_sighting.then(|| FrontendLimitation {
                        id: format!("ruby-{runner}-first-sighting-lines"),
                        scopes: vec![FrontendLimitationScope::Test],
                        reason:
                            "some lines came from Ruby's one-shot line coverage (code loaded without Supercov's probes), which records a line for the first test that reaches it, so a test's coverage is a lower bound and the run's is its upper one"
                                .into(),
                    }))
                    .collect(),
                })
                .collect(),
            structural_limitations,
        },
        request: CoverageReportRequest {
            run_id: run_id.into(),
            manifest,
            raw_results,
            generated_at: generated_at.into(),
            coverage_model: Some(ruby_coverage_model()),
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(test_exit_code)),
        },
        tests,
        interpreters,
        ruby_versions: ruby_versions.into_iter().collect(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    /// An attempt reported more than once keeps its worst outcome: a
    /// failure over a skip, a skip over a pass.
    #[test]
    fn outcomes_are_ranked_failure_skip_pass() {
        use super::outcome_severity;
        assert!(outcome_severity("error") > outcome_severity("skipped"));
        assert!(outcome_severity("skipped") > outcome_severity("passed"));
    }

    /// An outcome written before records named their runner is RSpec's.
    #[test]
    fn an_outcome_that_names_no_runner_is_rspecs() {
        let record = serde_json::from_str::<Record>(
            r#"{"t":"outcome","worker":"w","test":"t","retry":0,"phase":"call","outcome":"passed","xfail":false}"#,
        )
        .unwrap();
        assert!(matches!(record, Record::Outcome { runner, .. } if runner == RSPEC_RUNNER));
    }

    use super::*;
    use crate::{
        coverage_analysis::PointKind, frontend_protocol::validate_frontend_report_request,
        ruby_instrumenter::build_ruby_obligations,
    };

    fn frame(crc32: bool, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![1u8, 0, 0, 0];
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&transport_checksum(crc32, payload).to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(payload);
        while bytes.len() % 8 != 0 {
            bytes.push(0);
        }
        bytes
    }

    pub(crate) fn transport(records: &[serde_json::Value]) -> Vec<u8> {
        transport_of(true, records)
    }

    /// A transport checksummed with CRC-32 (version 2) or FNV-1a (1).
    fn transport_of(crc32: bool, records: &[serde_json::Value]) -> Vec<u8> {
        let mut body = Vec::new();
        for record in records {
            body.extend(frame(crc32, record.to_string().as_bytes()));
        }
        let capacity = TRANSPORT_HEADER_SIZE + body.len();
        let mut bytes = vec![0u8; TRANSPORT_HEADER_SIZE];
        bytes[..8].copy_from_slice(TRANSPORT_MAGIC);
        let version = if crc32 {
            TRANSPORT_VERSION
        } else {
            TRANSPORT_VERSION_FNV
        };
        bytes[8..12].copy_from_slice(&version.to_le_bytes());
        bytes[12..16].copy_from_slice(&(TRANSPORT_HEADER_SIZE as u32).to_le_bytes());
        bytes[16..24].copy_from_slice(&(capacity as u64).to_le_bytes());
        bytes[32..40].copy_from_slice(&7u64.to_le_bytes());
        bytes.extend(body);
        bytes
    }

    #[test]
    fn a_damaged_transport_is_refused_with_what_is_wrong() {
        // A killed interpreter, a full disk or another process writing into
        // the evidence directory each leave a transport like one of these.
        let process = serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]});
        let exit = serde_json::json!({"t":"exit","at":9});
        let valid = transport(&[process.clone(), exit.clone()]);
        // A runtime that could not load zlib checksums with FNV-1a, and says
        // so by its version; a record checksummed the other way is refused.
        let fnv = transport_of(false, &[process.clone(), exit.clone()]);
        let read = |bytes: &[u8]| match read_evidence_file(
            "main.7.a.mmap",
            bytes,
            "run-1",
            &mut Evidence::default(),
        ) {
            Ok(()) => "accepted".to_owned(),
            Err(error) => error.to_string(),
        };
        assert_eq!(read(&valid), "accepted");
        assert_eq!(read(&fnv), "accepted");
        let mut mislabelled = fnv.clone();
        mislabelled[8..12].copy_from_slice(&TRANSPORT_VERSION.to_le_bytes());
        assert!(read(&mislabelled).contains("payload checksum does not match"));
        // A transport its process never wrote to holds its header alone.
        assert_eq!(read(&transport(&[])), "accepted");
        // The first frame's header is at 64 and its payload at 80.
        let payload_end = 80 + process.to_string().len();
        assert_ne!(payload_end % 8, 0, "the frame has padding to corrupt");
        let set = |at: usize, value: &[u8]| {
            let mut bytes = valid.clone();
            bytes[at..at + value.len()].copy_from_slice(value);
            bytes
        };
        let mut truncated = valid[..payload_end].to_vec();
        truncated[16..24].copy_from_slice(&(payload_end as u64).to_le_bytes());
        let other_owner = transport(&[
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":8,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        let other_run = transport(&[
            serde_json::json!({"t":"process","v":1,"run":"run-2","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        for (bytes, reason) in [
            (set(0, b"X"), "header or version does not match"),
            (valid[..10].to_vec(), "header or version does not match"),
            (
                set(8, &9_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(12, &8_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(16, &8_u64.to_le_bytes()),
                "declared capacity is outside the mapped file",
            ),
            (set(24, &3_u64.to_le_bytes()), "3"),
            (set(32, &0_u64.to_le_bytes()), "process id is missing"),
            (set(64, &[2]), "commit marker or reserved bytes are invalid"),
            (
                set(68, &0_u32.to_le_bytes()),
                "payload length is outside the transport bound",
            ),
            (
                set(68, &4096_u32.to_le_bytes()),
                "payload extends past the mapped file",
            ),
            (truncated, "aligned frame extends past the mapped file"),
            (set(payload_end, &[1]), "frame padding is not zero"),
            (
                set(72, &0_u32.to_le_bytes()),
                "payload checksum does not match",
            ),
            (other_owner, "does not match the transport owner"),
            (other_run, "run-2"),
        ] {
            let said = read(&bytes);
            assert!(said.contains(reason), "{reason}: {said}");
        }
    }

    /// Each record a Ruby process writes is checked field by field: a
    /// transport whose process is sound but one record is not is refused for
    /// that record.
    #[test]
    fn a_record_that_breaks_one_rule_is_refused_for_it() {
        use serde_json::json;
        let process = |ruby: &str, v: u32| json!({"t":"process","v":v,"run":"run-1","pid":7,"worker":"main","ruby":ruby,"executable":"ruby","argv":["x.rb"]});
        let read = |records: &[serde_json::Value]| match read_evidence_file(
            "main.7.a.mmap",
            &transport(records),
            "run-1",
            &mut Evidence::default(),
        ) {
            Ok(()) => "accepted".to_owned(),
            Err(error) => error.to_string(),
        };
        let ok = process("3.4.1", 1);
        assert_eq!(read(std::slice::from_ref(&ok)), "accepted");
        let phase = |ctx: u64, phase: &str, worker: &str, test: &str| json!({"t":"phase","ctx":ctx,"at":1,"worker":worker,"test":test,"retry":0,"phase":phase});
        let outcome = |phase: &str, outcome: &str, runner: &str| json!({"t":"outcome","worker":"main","test":"T","retry":0,"phase":phase,"outcome":outcome,"xfail":false,"runner":runner});
        for (records, said) in [
            (
                vec![process("3.4.1", 2)],
                "unsupported Ruby evidence version 2",
            ),
            (vec![process("3.2.9", 1)], "the test command ran Ruby 3.2.9"),
            (vec![process("3", 1)], "the test command ran Ruby 3"),
            (vec![process("x.y", 1)], "the test command ran Ruby x.y"),
            (
                vec![ok.clone(), phase(0, "call", "main", "T")],
                "phase context 0 is reserved",
            ),
            (
                vec![ok.clone(), phase(1, "before", "main", "T")],
                "unknown test phase",
            ),
            (
                vec![ok.clone(), phase(1, "call", "main", " ")],
                "must name a worker and test",
            ),
            (
                vec![ok.clone(), phase(1, "call", " ", "T")],
                "must name a worker and test",
            ),
            (
                vec![ok.clone(), outcome("after", "passed", "rspec")],
                "unknown test outcome phase",
            ),
            (
                vec![ok.clone(), outcome("call", "pending", "rspec")],
                "unknown test outcome",
            ),
            (
                vec![ok.clone(), outcome("call", "passed", "bacon")],
                "unknown Ruby test runner",
            ),
            (
                vec![
                    ok.clone(),
                    outcome("call", "passed", "rspec"),
                    outcome("call", "passed", "minitest"),
                ],
                "reported by two runners",
            ),
            (
                vec![ok.clone(), json!({"t":"ids","first":3,"names":["a"]})],
                "continue where the last ones ended",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"ids","first":0,"names":["a"]}),
                    json!({"t":"hits","ctx":0,"n":[5]}),
                ],
                "hit number has no name",
            ),
            (
                vec![ok.clone(), json!({"t":"dec","ctx":0,"id":"d","v":"","o":0})],
                "digits must be 0, 1 or 2",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"dec","ctx":0,"id":"d","v":"13","o":0}),
                ],
                "digits must be 0, 1 or 2",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"dec","ctx":0,"id":"d","v":"12","o":2}),
                ],
                "outcome must be 0 or 1",
            ),
            // Hits and decisions in a context no phase opened.
            (
                vec![
                    ok.clone(),
                    json!({"t":"ids","first":0,"names":["a"]}),
                    json!({"t":"hits","ctx":3,"n":[0]}),
                ],
                "context 3",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"dec","ctx":3,"id":"d","v":"12","o":1}),
                ],
                "context 3",
            ),
        ] {
            let got = read(&records);
            assert!(got.contains(said), "{said}: {got}");
        }
        // The same runner reporting an attempt twice is one attempt.
        assert_eq!(
            read(&[
                ok.clone(),
                outcome("setup", "passed", "rspec"),
                outcome("call", "passed", "rspec")
            ]),
            "accepted"
        );
    }

    #[test]
    fn a_transport_too_short_or_with_bad_frame_bytes_is_refused() {
        let valid = transport(&[
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        let read = |bytes: &[u8]| match read_evidence_file(
            "main.7.a.mmap",
            bytes,
            "run-1",
            &mut Evidence::default(),
        ) {
            Ok(()) => "accepted".to_owned(),
            Err(error) => error.to_string(),
        };
        let set = |at: usize, value: &[u8]| {
            let mut bytes = valid.clone();
            bytes[at..at + value.len()].copy_from_slice(value);
            bytes
        };
        for (bytes, reason) in [
            (valid[..10].to_vec(), "header or version does not match"),
            (
                set(8, &99_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(16, &(TRANSPORT_HEADER_SIZE as u64 - 1).to_le_bytes()),
                "declared capacity is outside the mapped file",
            ),
            (
                set(12, &1_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(16, &u64::MAX.to_le_bytes()),
                "declared capacity is outside the mapped file",
            ),
            (set(65, &[1]), "commit marker or reserved bytes are invalid"),
            (set(76, &[1]), "commit marker or reserved bytes are invalid"),
            (
                set(68, &((TRANSPORT_MAX_RECORD_SIZE + 1) as u32).to_le_bytes()),
                "payload length is outside the transport bound",
            ),
        ] {
            let said = read(&bytes);
            assert!(said.contains(reason), "{reason}: {said}");
        }
    }

    /// Value outcomes come a context at a time, numbered as hits are: each
    /// bit an outcome, credited to the test and to its first assertion's
    /// evidence while that is still being gathered.
    #[test]
    fn value_outcomes_are_read_by_number_and_bit() {
        let directory = temporary("values");
        let read = |records: &[serde_json::Value]| {
            fs::write(directory.join("main.7.a.mmap"), transport(records)).unwrap();
            read_evidence_directory(&directory, "run-1")
        };
        let head = [
            json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["x.rb"]}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"T#test_a","retry":0,"phase":"call"}),
            json!({"t":"ids","first":0,"names":["a.rb:1:1-1:2#nil","a.rb:1:1-1:2#true"]}),
        ];
        let mut records = head.to_vec();
        records.push(json!({"t":"cmps","ctx":1,"n":[0,1],"o":[1,6]}));
        records.push(json!({"t":"cmps","ctx":1,"n":[],"o":[]}));
        records.push(json!({"t":"assert","ctx":1}));
        // After the first assertion, and empty: nothing more.
        records.push(json!({"t":"cmps","ctx":1,"n":[],"o":[]}));
        records.push(json!({"t":"exit","at":9}));
        let evidence = read(&records).unwrap();
        let mut seen = BTreeMap::new();
        for (identity, observed) in &evidence.per_identity {
            for (id, outcomes) in &observed.values {
                seen.insert(
                    format!("{}/{id}", identity.phase),
                    outcomes.iter().cloned().collect::<Vec<_>>().join(","),
                );
            }
        }
        assert_eq!(
            seen.get("call/a.rb:1:1-1:2#nil").map(String::as_str),
            Some("same")
        );
        assert_eq!(
            seen.get("call/a.rb:1:1-1:2#true").map(String::as_str),
            Some("differs,unknown")
        );
        assert_eq!(
            seen.get("assertion/a.rb:1:1-1:2#true").map(String::as_str),
            Some("differs,unknown"),
            "{seen:?}"
        );
        for (bad, reason) in [
            (
                json!({"t":"cmps","ctx":1,"n":[0],"o":[]}),
                "differ in length",
            ),
            (json!({"t":"cmps","ctx":1,"n":[9],"o":[1]}), "has no name"),
            (
                json!({"t":"cmps","ctx":5,"n":[0],"o":[1]}),
                "UnknownContext",
            ),
        ] {
            let mut records = head.to_vec();
            records.push(bad);
            let error = format!("{:?}", read(&records).unwrap_err());
            assert!(error.contains(reason), "{error}");
        }
        // Values alone, outside any test, are the run's background.
        let mut next = 0;
        let obligations = crate::ruby_instrumenter::build_ruby_obligations_with(
            "a.rb", b"x = 1\n", &mut next, true,
        )
        .unwrap();
        fs::write(
            directory.join("main.7.a.mmap"),
            transport(&[
                head[0].clone(),
                head[1].clone(),
                head[2].clone(),
                json!({"t":"cmps","ctx":0,"n":[0],"o":[2]}),
                json!({"t":"outcome","worker":"main","test":"T#test_a","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest"}),
                json!({"t":"exit","at":9}),
            ]),
        )
        .unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        assert!(
            run.request
                .raw_results
                .iter()
                .any(|raw| raw.test == "Ruby load and background execution"),
            "{:?}",
            run.request
                .raw_results
                .iter()
                .map(|raw| &raw.test)
                .collect::<Vec<_>>()
        );
        fs::remove_dir_all(&directory).unwrap();
    }

    fn temporary(name: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "supercov-ruby-evidence-{}-{nonce}-{name}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn declares_the_gap_when_a_process_never_reported() {
        // Coverage's own result is read in the `at_exit` that writes the exit
        // record, so a transport without one belongs to a process that was
        // killed or left through `exit!`. What it observed is unrecoverable and
        // unknowable, so the run says so rather than reporting those lines as
        // uncovered. The same records WITH an exit record must stay silent, or
        // every ordinary run would claim a gap it does not have.
        let source = "def f(a)\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let base = [
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["child.rb"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"hit","ctx":1,"id":statement.id}),
            serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest"}),
        ];

        let killed = temporary("killed");
        fs::write(killed.join("main.7.a.mmap"), transport(&base)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &killed,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        let declared = serde_json::to_string(&run.request.manifest.limitations).unwrap();
        assert!(
            declared.contains("ruby-process-did-not-report"),
            "a process that never reported must declare the gap: {declared}"
        );
        fs::remove_dir_all(&killed).unwrap();

        let mut clean = base.to_vec();
        clean.push(serde_json::json!({"t":"exit","at":9}));
        let reported = temporary("reported");
        fs::write(reported.join("main.7.a.mmap"), transport(&clean)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &reported,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        let declared = serde_json::to_string(&run.request.manifest.limitations).unwrap();
        assert!(
            !declared.contains("ruby-process-did-not-report"),
            "a process that reported cleanly must declare nothing: {declared}"
        );
        fs::remove_dir_all(&reported).unwrap();
    }

    // A path is only absolute in the platform's own spelling: "/project" is a
    // relative path on Windows, where an absolute one needs a drive. The
    // runtimes report whatever the interpreter loaded, so these fixtures have
    // to speak the host's dialect too.
    fn under(first: &str, rest: &str) -> String {
        let mut path = std::path::PathBuf::from(if cfg!(windows) {
            format!("C:\\{first}")
        } else {
            format!("/{first}")
        });
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            path.push(part);
        }
        path.to_string_lossy().into_owned()
    }

    fn assertion_sources(run: &RubyFrontendRun) -> Vec<String> {
        run.request.raw_results[0]
            .phases
            .iter()
            .filter(|phase| phase.kind == "assertion")
            .filter_map(|phase| phase.source.clone())
            .collect()
    }

    fn run_with_sites(
        name: &str,
        sites: &[serde_json::Value],
        outcome_file: Option<&str>,
        root: &str,
    ) -> RubyFrontendRun {
        let source = "def f(a)\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let mut outcome = serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest"});
        if let Some(file) = outcome_file {
            outcome["file"] = serde_json::json!(file);
        }
        let mut records = vec![
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"assert","ctx":1}),
        ];
        records.extend(sites.iter().cloned());
        records.push(outcome);
        records.push(serde_json::json!({"t":"exit","at":9}));
        let directory = temporary(name);
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(root),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        fs::remove_dir_all(directory).unwrap();
        run
    }

    #[test]
    fn a_test_s_assertions_are_its_one_assertion_phase() {
        // The per-test assertion phase carries the evidence from the first
        // assertion on; there is no separate phase per assertion line.
        let run = run_with_sites("ruby-assertion-phase", &[], None, &under("project", ""));
        assert_eq!(assertion_sources(&run), vec!["MTest#test_x".to_string()]);
    }

    #[test]
    fn the_runner_names_the_test_file_in_either_path_form() {
        // Minitest keeps the path the interpreter loaded, which may be
        // relative; a backtrace is absolute. Both name the same project file,
        // and an adapter that names none falls back to the identity.
        let root = under("project", "");
        for reported in [
            under("project", "test/m_test.rb"),
            "test/m_test.rb".to_owned(),
            "./test/m_test.rb".to_owned(),
        ] {
            let run = run_with_sites("asite-file", &[], Some(reported.as_str()), &root);
            assert_eq!(
                run.request.raw_results[0].test_file.as_deref(),
                Some("test/m_test.rb"),
                "{reported} should resolve to the project path"
            );
        }
        let without = run_with_sites("asite-nofile", &[], None, &root);
        assert_eq!(
            without.request.raw_results[0].test_file.as_deref(),
            Some("MTest#test_x"),
            "an adapter that cannot name a file keeps the identity fallback"
        );
    }

    #[test]
    fn a_phase_a_runner_reported_more_than_once_is_one_phase() {
        // The Python path lost a suite's whole run to a repeated phase id
        // (#40). No Ruby runner reports a phase twice today, but the reader is
        // the same shape, and a run is too much to lose to it.
        let source = "def f(a)\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let again = |outcome: &str| {
            serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,
                               "phase":"call","outcome":outcome,"xfail":false,"runner":"minitest"})
        };
        let records = [
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"hit","ctx":1,"id":statement.id}),
            again("passed"),
            again("failed"),
            again("passed"),
            serde_json::json!({"t":"exit","at":9}),
        ];
        let directory = temporary("repeated-phase");
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            1,
            Path::new(""),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let test = &run.request.raw_results[0];
        assert_eq!(test.phases.len(), 1, "{:?}", test.phases);
        assert_eq!(test.status.as_deref(), Some("failed"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_hit_recorded_again_is_one_hit_of_its_phase() {
        // The runtime names an id once per test, but a phase's hits are a set
        // however often a record repeats one: within a record, across
        // records, and before and after the test's first assertion.
        let source = "def f(a)\n  a\nend\n\ndef g(b)\n  b\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statements: Vec<_> = obligations
            .manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Statement)
            .map(|point| point.id.clone())
            .collect();
        let records = [
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
            serde_json::json!({"t":"ids","first":0,"names":[statements[0], statements[1]]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"hits","ctx":1,"n":[0, 0]}),
            serde_json::json!({"t":"hits","ctx":1,"n":[0]}),
            serde_json::json!({"t":"assert","ctx":1}),
            serde_json::json!({"t":"hits","ctx":1,"n":[1, 0]}),
            serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest"}),
            serde_json::json!({"t":"exit","at":9}),
        ];
        let directory = temporary("repeated-hits");
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        fs::remove_dir_all(directory).unwrap();
        let result = &run.request.raw_results[0];
        let hits_of = |kind: &str| -> Vec<String> {
            let phase = result
                .phases
                .iter()
                .find(|phase| phase.kind == kind)
                .unwrap();
            result
                .runtime
                .iter()
                .filter(|snapshot| snapshot.phase_id.as_deref() == Some(phase.id.as_str()))
                .flat_map(|snapshot| snapshot.hits.iter().cloned())
                .collect()
        };
        assert_eq!(hits_of("assertion"), [statements[0].clone()]);
        let mut both = statements[..2].to_vec();
        both.sort();
        assert_eq!(hits_of("test"), both);
    }

    #[test]
    fn evidence_before_the_first_assertion_links_to_it_when_the_test_passes() {
        // The runtime's marker says everything the call phase recorded so far
        // ran before an assertion. That evidence carries an assertion phase
        // that passed with the test; what ran after the marker, and all of a
        // test that failed, stays execution only. A second marker is inert.
        let source = "def f(a)\n  a\nend\n\ndef g(b)\n  b\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statements: Vec<_> = obligations
            .manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Statement)
            .collect();
        let (before, after) = (&statements[0].id, &statements[1].id);
        let run_with = |name: &str, outcome: &str| {
            let records = [
                serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
                serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
                serde_json::json!({"t":"hit","ctx":1,"id":before}),
                serde_json::json!({"t":"assert","ctx":1}),
                serde_json::json!({"t":"assert","ctx":1}),
                serde_json::json!({"t":"hit","ctx":1,"id":after}),
                serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":outcome,"xfail":false,"runner":"minitest"}),
                serde_json::json!({"t":"exit","at":9}),
            ];
            let directory = temporary(name);
            fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
            let run = build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
            )
            .unwrap();
            validate_frontend_report_request(&run.declaration, &run.request).unwrap();
            fs::remove_dir_all(directory).unwrap();
            run
        };
        // A snapshot names its phase once: its hits are that phase's.
        let events_of = |result: &RawTestResult, phase: &str| -> BTreeSet<String> {
            result
                .runtime
                .iter()
                .filter(|snapshot| snapshot.phase_id.as_deref() == Some(phase))
                .flat_map(|snapshot| snapshot.hits.iter().cloned())
                .collect()
        };

        let run = run_with("asserted-passed", "passed");
        let passed = &run.request.raw_results[0];
        assert_eq!(passed.test, "MTest#test_x");
        let assertion = passed
            .phases
            .iter()
            .find(|phase| phase.kind == "assertion")
            .expect("the asserting test carries an assertion phase");
        assert_eq!(assertion.status.as_deref(), Some("passed"));
        assert_eq!(
            events_of(passed, &assertion.id),
            BTreeSet::from([before.clone()]),
            "only what ran before the marker is the assertion's evidence"
        );
        let test_phase = passed
            .phases
            .iter()
            .find(|phase| phase.kind == "test")
            .unwrap();
        assert_eq!(
            events_of(passed, &test_phase.id),
            BTreeSet::from([before.clone(), after.clone()]),
            "the test phase keeps everything it ran"
        );
        assert_eq!(
            run.declaration.runners[0].attribution.assertion,
            AttributionPrecision::Exact
        );

        let run = run_with("asserted-failed", "failed");
        let failed = &run.request.raw_results[0];
        let assertion = failed
            .phases
            .iter()
            .find(|phase| phase.kind == "assertion")
            .unwrap();
        assert_eq!(
            assertion.status.as_deref(),
            Some("failed"),
            "a failed test's assertion witnessed nothing"
        );
    }

    #[test]
    fn joins_rspec_and_minitest_outcomes_into_exact_results() {
        let source = "def f(a, b)\n  if a && b\n    1\n  else\n    0\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let decision = &obligations.manifest.decisions[0];
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let directory = temporary("join");
        let records = [
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["rspec"]}),
            serde_json::json!({"t":"hit","ctx":0,"id":statement.id}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
            serde_json::json!({"t":"dec","ctx":1,"id":decision.id,"v":"22","o":1}),
            serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"setup","outcome":"passed","xfail":false,"runner":"rspec"}),
            serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
            serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"teardown","outcome":"passed","xfail":false,"runner":"rspec"}),
            serde_json::json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":"skipped","xfail":false,"runner":"minitest"}),
            serde_json::json!({"t":"exit","at":9}),
        ];
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        assert_eq!(run.tests, 2);
        let runners = run
            .declaration
            .runners
            .iter()
            .map(|runner| runner.runner.clone())
            .collect::<Vec<_>>();
        assert_eq!(runners, ["minitest", "rspec"]);
        assert_eq!(run.ruby_versions, ["4.0.6"]);
        // What ran while loading is no test's, so it is in no kind's row.
        let background = run
            .request
            .raw_results
            .iter()
            .find(|raw| raw.role == "background")
            .unwrap();
        assert_eq!(background.provenance.kind, "background");
        fs::remove_dir_all(directory).unwrap();
    }

    /// An expected failure is expected to fail; a phase the runtime entered
    /// and the runner never reported is a failed phase that says so; a file
    /// limitation takes the file's obligations out; and one naming an
    /// obligation the run does not have is refused.
    #[test]
    fn expected_failures_unreported_phases_and_limitations_read_as_what_they_are() {
        let source = "def f(a)\n  if a\n    1\n  else\n    0\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let run_with = |label: &str, extra: &[serde_json::Value]| {
            let directory = temporary(label);
            let mut records = vec![
                serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"]}),
                serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call","outcome":"failed","xfail":true,"runner":"rspec"}),
                serde_json::json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":"spec/m_spec.rb[1:2]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"hit","ctx":2,"id":statement.id}),
                // Reported as it ran, then the worker died in its teardown.
                serde_json::json!({"t":"phase","ctx":3,"at":7,"worker":"main","test":"spec/m_spec.rb[1:3]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:3]","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
                serde_json::json!({"t":"phase","ctx":4,"at":8,"worker":"main","test":"spec/m_spec.rb[1:3]","retry":0,"phase":"teardown"}),
                serde_json::json!({"t":"hit","ctx":4,"id":statement.id}),
            ];
            records.extend(extra.iter().cloned());
            records.push(serde_json::json!({"t":"exit","at":9}));
            fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
            let run = build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
            );
            fs::remove_dir_all(directory).unwrap();
            run
        };
        let run = run_with(
            "outcomes",
            &[serde_json::json!({"t":"limitation","id":"ruby-iseq-unmapped","reason":"no ranges","file":"lib/m.rb"})],
        )
        .unwrap();
        let result = |test: &str| {
            run.request
                .raw_results
                .iter()
                .find(|raw| raw.test == test)
                .unwrap()
        };
        let expected = result("spec/m_spec.rb[1:1]");
        assert_eq!(expected.expected_status.as_deref(), Some("failed"));
        let unreported = result("spec/m_spec.rb[1:2]");
        assert_eq!(unreported.status.as_deref(), Some("failed"));
        assert!(unreported.phases.iter().any(|phase| {
            phase.error.as_deref() == Some("the phase started but the runner reported no outcome")
        }));
        let died = result("spec/m_spec.rb[1:3]");
        assert_eq!(died.status.as_deref(), Some("failed"));
        let phases = died
            .phases
            .iter()
            .map(|phase| (phase.kind.as_str(), phase.status.as_deref()))
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            [("test", Some("passed")), ("teardown", Some("failed"))]
        );
        assert_eq!(died.runtime.len(), 1);
        assert!(run.request.manifest.unmeasured.contains(&statement.id));
        assert!(matches!(
            run_with(
                "unknown-obligation",
                &[serde_json::json!({"t":"limitation","id":"ruby-decision-folded","reason":"folded","obligation":"nope"})],
            ),
            Err(RubyEvidenceError::UnknownObligation(id)) if id == "nope"
        ));
    }

    #[test]
    fn an_rspec_example_carries_its_tags_and_description_and_a_level_tag_is_its_kind() {
        let source = "def f(a)\n  a ? 1 : 0\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let directory = temporary("tags");
        let outcome = |phase: &str| serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":phase,"outcome":"passed","xfail":false,"runner":"rspec","tags":["api","e2e"],"title":"M pays a member"});
        let records = [
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.10","executable":"ruby","argv":["rspec"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
            outcome("setup"),
            outcome("call"),
            outcome("teardown"),
            serde_json::json!({"t":"exit","at":9}),
        ];
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        let test = run
            .request
            .raw_results
            .iter()
            .find(|raw| raw.role == "test")
            .unwrap();
        assert_eq!(test.provenance.tags, ["api", "e2e"]);
        assert_eq!(test.provenance.kind, "e2e");
        assert_eq!(test.title.as_deref(), Some("M pays a member"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn fails_closed_without_an_interpreter() {
        let mut probe = 0;
        let obligations = build_ruby_obligations("m.rb", b"x = 1\n", &mut probe).unwrap();
        let directory = temporary("empty");
        assert!(matches!(
            build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new("")
            ),
            Err(RubyEvidenceError::NoInterpreter)
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A phase's snapshot names only obligations of the manifest, with
    /// vectors as long as their decision's conditions; a branch outcome's
    /// hit is one.
    #[test]
    fn a_snapshot_is_read_against_the_manifest() {
        use crate::coverage_report::{BranchAlternativeMeta, BranchMeta};
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![DecisionMeta {
                id: "d".into(),
                file: "lib/a.rb".into(),
                line: 1,
                column: 0,
                source: "a && b".into(),
                conditions: vec!["a".into(), "b".into()],
                kind: "if".into(),
            }],
            points: vec![],
            branches: vec![BranchMeta {
                id: "b".into(),
                kind: "if".into(),
                file: "lib/a.rb".into(),
                line: 1,
                column: 0,
                source: "a && b".into(),
                alternatives: vec![BranchAlternativeMeta {
                    id: "alt".into(),
                    label: "then".into(),
                }],
            }],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let index = ManifestIndex::new(&manifest);
        let observed = |hits: &[&str], vectors: &[(&str, Vec<Option<bool>>)]| {
            let mut observations = Observations::default();
            observations
                .hits
                .extend(hits.iter().map(|hit| hit.to_string()));
            for (id, values) in vectors {
                observations
                    .vectors
                    .entry(id.to_string())
                    .or_default()
                    .insert((values.clone(), true));
            }
            let names = Names::default();
            snapshot(
                &index,
                &OrderedNames::new(&index, &names),
                &observations,
                "p",
            )
        };
        assert!(
            matches!(observed(&["zzz"], &[]), Err(RubyEvidenceError::UnknownObligation(id)) if id == "zzz")
        );
        assert!(
            matches!(observed(&[], &[("zzz", vec![])]), Err(RubyEvidenceError::UnknownObligation(id)) if id == "zzz")
        );
        assert!(matches!(
            observed(&[], &[("d", vec![Some(true)])]),
            Err(RubyEvidenceError::InvalidVector {
                expected: 2,
                actual: 1,
                ..
            })
        ));
        let good = observed(&["alt"], &[("d", vec![Some(true), Some(false)])])
            .ok()
            .unwrap();
        assert_eq!(good.hits, ["alt".to_owned()]);
        assert_eq!(good.decisions.len(), 1);
    }

    #[test]
    fn an_evidence_directory_holds_only_transports_and_a_path_only_project_files() {
        let project = crate::test_directory::native("/project");
        let root = Path::new(&project);
        assert_eq!(relative(root, &project), None);
        assert_eq!(relative(root, "../lib/m.rb"), None);
        let elsewhere = crate::test_directory::native("/elsewhere/m.rb");
        assert_eq!(relative(root, &elsewhere), None);
        assert_eq!(relative(root, "./lib/m.rb").as_deref(), Some("lib/m.rb"));
        let base = temporary("entries");
        let read = |directory: &Path| match read_evidence_directory(directory, "run-1") {
            Ok(evidence) => format!("ok {}", evidence.interpreters),
            Err(error) => format!("{error:?}"),
        };
        assert_eq!(read(&base.join("missing")), "ok 0");
        fs::write(base.join("file"), b"x").unwrap();
        assert!(read(&base.join("file")).starts_with("Io"));
        for (label, make) in [("notes", "notes.txt"), ("nested", "inner.mmap")] {
            let directory = base.join(label);
            fs::create_dir(&directory).unwrap();
            if label == "nested" {
                fs::create_dir(directory.join(make)).unwrap();
            } else {
                fs::write(directory.join(make), b"x").unwrap();
            }
            assert_eq!(read(&directory), format!("UnsafeEntry({make:?})"));
        }
        // A transport that cannot be mapped.
        let directory = base.join("unmapped");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("a.mmap"), b"").unwrap();
        assert!(crate::fault::during("ruby-evidence-map", || read(&directory)).starts_with("Io"));
        // macOS names no file that is not UTF-8.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let directory = base.join("bytes");
            fs::create_dir(&directory).unwrap();
            fs::write(
                directory.join(std::ffi::OsStr::from_bytes(b"\xff.mmap")),
                b"",
            )
            .unwrap();
            assert_eq!(read(&directory), "UnsafeEntry(\"<non-utf8>\")");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    /// Every record of a run's evidence with each of its fields gone, null
    /// or of another kind, and each record gone: the run is built or
    /// refused, never with a panic.
    #[test]
    fn evidence_with_any_field_damaged_is_read_or_refused() {
        let source = "def f(a, b)\n  return 1 if a && b\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap()
            .id
            .clone();
        let decision = obligations.manifest.decisions[0].id.clone();
        let test = "spec/m_spec.rb[1:1]";
        let records = vec![
            serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"}),
            serde_json::json!({"t":"lines","mode":"exact"}),
            serde_json::json!({"t":"ids","first":0,"names":[statement]}),
            serde_json::json!({"t":"hits","ctx":0,"n":[0]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":test,"retry":0,"phase":"call"}),
            serde_json::json!({"t":"assert","ctx":1}),
            serde_json::json!({"t":"hit","ctx":1,"id":statement}),
            serde_json::json!({"t":"dec","ctx":1,"id":decision,"v":"22","o":1}),
            serde_json::json!({"t":"limitation","id":"ruby-iseq-unmapped","reason":"no ranges","file":"lib/m.rb"}),
            serde_json::json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
            serde_json::json!({"t":"exit","at":9}),
        ];
        let build = |records: &[serde_json::Value]| {
            let directory = temporary("damaged-fields");
            fs::write(directory.join("main.7.a.mmap"), transport(records)).unwrap();
            let built = build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
            )
            .is_ok();
            fs::remove_dir_all(directory).unwrap();
            built
        };
        assert!(build(&records));
        let mut refused = 0;
        for (index, record) in records.iter().enumerate() {
            let mut without = records.clone();
            without.remove(index);
            refused += usize::from(!build(&without));
            for key in record.as_object().unwrap().keys() {
                let other = match &record[key] {
                    serde_json::Value::String(_) => serde_json::json!(7),
                    _ => serde_json::json!("x"),
                };
                for damaged in [None, Some(serde_json::json!(null)), Some(other)] {
                    let mut changed = records.clone();
                    let fields = changed[index].as_object_mut().unwrap();
                    match damaged {
                        None => drop(fields.remove(key)),
                        Some(value) => drop(fields.insert(key.clone(), value)),
                    }
                    refused += usize::from(!build(&changed));
                }
            }
        }
        assert!(refused > 20, "{refused}");
    }

    /// An obligation the manifest does not hold, hit in any kind of phase --
    /// one reported, one left without its outcome, one of a test that
    /// reported nothing, the load's background -- refuses the run.
    #[test]
    fn an_unknown_obligation_in_any_phase_refuses_the_run() {
        let obligations = build_ruby_obligations("lib/m.rb", b"def f\n  1\nend\n", &mut 0).unwrap();
        let test = "spec/m_spec.rb[1:1]";
        let process = serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"});
        let phase = |ctx: u64, phase: &str| serde_json::json!({"t":"phase","ctx":ctx,"at":5,"worker":"main","test":test,"retry":0,"phase":phase});
        let outcome = |phase: &str| serde_json::json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":phase,"outcome":"passed","xfail":false,"runner":"rspec"});
        let unknown = |ctx: u64| serde_json::json!({"t":"hit","ctx":ctx,"id":"rb:unknown"});
        let exit = serde_json::json!({"t":"exit","at":9});
        for (label, records) in [
            (
                "reported",
                vec![
                    process.clone(),
                    phase(1, "call"),
                    unknown(1),
                    outcome("call"),
                    exit.clone(),
                ],
            ),
            (
                "unreported phase",
                vec![
                    process.clone(),
                    phase(1, "setup"),
                    outcome("setup"),
                    phase(2, "call"),
                    unknown(2),
                    exit.clone(),
                ],
            ),
            (
                "no outcome",
                vec![
                    process.clone(),
                    phase(1, "call"),
                    outcome("call"),
                    serde_json::json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":"spec/m_spec.rb[1:2]","retry":0,"phase":"call"}),
                    unknown(2),
                    exit.clone(),
                ],
            ),
            (
                "background",
                vec![
                    process.clone(),
                    unknown(0),
                    phase(1, "call"),
                    outcome("call"),
                    exit.clone(),
                ],
            ),
        ] {
            let directory = temporary("unknown-obligation");
            fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
            let built = build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
            );
            assert!(
                matches!(built, Err(RubyEvidenceError::UnknownObligation(ref id)) if id == "rb:unknown"),
                "{label}: {:?}",
                built.err()
            );
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn a_transport_without_a_process_record_declares_no_lost_process() {
        let mut evidence = Evidence::default();
        read_evidence_file(
            "main.7.a.mmap",
            &transport(&[serde_json::json!({"t":"exit","at":9})]),
            "run-1",
            &mut evidence,
        )
        .unwrap();
        assert_eq!(evidence.interpreters, 0);
        assert!(evidence.limitations.is_empty());
    }

    #[test]
    fn background_reads_only_what_it_observed_and_an_unexpected_pass_fails_its_assertions() {
        let source = "def f(a, b)\n  return 1 if a && b\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let run = |label: &str, background: serde_json::Value| {
            let directory = temporary(label);
            let records = [
                serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"}),
                // Every file stays probed test by test.
                serde_json::json!({"t":"lines","mode":"exact"}),
                serde_json::json!({"t":"ids","first":0,"names":[statement.id]}),
                background,
                serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"assert","ctx":1}),
                serde_json::json!({"t":"hit","ctx":1,"id":statement.id}),
                // Pending, and it passed.
                serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call","outcome":"passed","xfail":true,"runner":"rspec"}),
                serde_json::json!({"t":"exit","at":9}),
            ];
            fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
            let run = build_ruby_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
            )
            .unwrap();
            fs::remove_dir_all(directory).unwrap();
            validate_frontend_report_request(&run.declaration, &run.request).unwrap();
            run
        };
        let empty = run(
            "empty-background",
            serde_json::json!({"t":"hits","ctx":0,"n":[]}),
        );
        assert_eq!(empty.request.raw_results.len(), 1);
        let test = &empty.request.raw_results[0];
        assert_eq!(test.attribution, crate::coverage_report::ATTRIBUTION_EXACT);
        let assertion = test
            .phases
            .iter()
            .find(|phase| phase.kind == "assertion")
            .unwrap();
        assert_eq!(assertion.status.as_deref(), Some("failed"));
        // A vector alone is something observed.
        let vectors = run(
            "vector-background",
            serde_json::json!({"t":"dec","ctx":0,"id":obligations.manifest.decisions[0].id,"v":"11","o":1}),
        );
        let roles = vectors
            .request
            .raw_results
            .iter()
            .map(|raw| raw.role.as_str())
            .collect::<Vec<_>>();
        assert_eq!(roles, ["test", "background"]);
    }

    #[test]
    fn a_request_credited_by_time_keeps_the_partial_attribution_one_shot_lines_gave() {
        let source = "def f(a)\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = &obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap()
            .id;
        let attribution = |run: &RubyFrontendRun| {
            run.request
                .raw_results
                .iter()
                .find(|raw| raw.role == "test")
                .unwrap()
                .attribution
                .clone()
        };
        // A suite's own process, answering a request while its test runs.
        let directory = temporary("by-time-partial");
        fs::write(
            directory.join("main.7.a.mmap"),
            transport(&[
                serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.3.6","executable":"ruby","argv":["rspec"]}),
                serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"phase","ctx":2,"at":6,"worker":REQUEST_WORKER,"test":"1","retry":0,"phase":"call"}),
                serde_json::json!({"t":"hit","ctx":2,"id":statement}),
                // A value the request's code compared goes with its hits.
                serde_json::json!({"t":"ids","first":0,"names":["a.rb:1:1-1:2#nil"]}),
                serde_json::json!({"t":"cmps","ctx":2,"n":[0],"o":[1]}),
                serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
                serde_json::json!({"t":"exit","at":9}),
            ]),
        )
        .unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(
            attribution(&run),
            crate::coverage_report::ATTRIBUTION_PARTIAL
        );

        // A server's process, answering a browser test's request.
        let directory = temporary("server-partial");
        fs::write(
            directory.join("main.7.a.mmap"),
            transport(&[
                serde_json::json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"3.3.6","executable":"ruby","argv":["puma"]}),
                serde_json::json!({"t":"phase","ctx":1,"at":150,"worker":REQUEST_WORKER,"test":"1","retry":0,"phase":"call"}),
                serde_json::json!({"t":"hit","ctx":1,"id":statement}),
                serde_json::json!({"t":"exit","at":300}),
            ]),
        )
        .unwrap();
        let served = ServedTest {
            worker: "playwright:w0".into(),
            test_id: "one".into(),
            retry: 0,
            name: "one".into(),
            title: "one".into(),
            file: "tests/a.spec.js".into(),
            status: "passed".into(),
            expected_status: "passed".into(),
            provenance: TestProvenance::default(),
            window: Some((100, 200)),
            attempt_id: None,
        };
        let run = build_ruby_server_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            &[served],
        )
        .unwrap();
        fs::remove_dir_all(&directory).unwrap();
        assert_eq!(
            attribution(&run),
            crate::coverage_report::ATTRIBUTION_PARTIAL
        );
        // A server that left no interpreter's evidence, or evidence that is
        // no directory, makes no run.
        let server_run = |directory: &Path| {
            build_ruby_server_run(
                &obligations.manifest,
                directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                &[],
            )
        };
        fs::create_dir_all(&directory).unwrap();
        assert!(matches!(
            server_run(&directory),
            Err(RubyEvidenceError::NoInterpreter)
        ));
        fs::remove_dir_all(&directory).unwrap();
        fs::write(&directory, b"x").unwrap();
        assert!(matches!(
            server_run(&directory),
            Err(RubyEvidenceError::Io(_))
        ));
        fs::remove_file(directory).unwrap();
    }

    #[test]
    fn each_ruby_evidence_error_says_what_failed() {
        use super::RubyEvidenceError as E;
        let messages = [
            E::Io("gone".into()),
            E::UnsafeEntry("../e".into()),
            E::InvalidRecord {
                file: "e".into(),
                line: 2,
                reason: "json".into(),
            },
            E::InvalidTransport {
                file: "e".into(),
                reason: "size".into(),
            },
            E::DroppedRecords {
                file: "e".into(),
                count: 3,
            },
            E::RunMismatch {
                expected: "a".into(),
                actual: "b".into(),
            },
            E::UnsupportedVersion(9),
            E::UnknownContext {
                file: "e".into(),
                line: 2,
                context: 7,
            },
            E::UnknownObligation("o".into()),
            E::InvalidVector {
                id: "d".into(),
                expected: 2,
                actual: 3,
            },
            E::NoInterpreter,
            E::NoTests,
            E::UnsupportedRuby("3.2.0".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "could not read Ruby evidence: gone",
                "unsafe Ruby evidence entry: ../e",
                "invalid Ruby evidence record e:2: json",
                "invalid Ruby evidence transport e: size",
                "Ruby evidence transport e exhausted its bounded capacity and dropped 3 record(s)",
                "Ruby evidence belongs to run b, expected a",
                "unsupported Ruby evidence version 9",
                "Ruby evidence e:2 references undeclared context 7",
                "Ruby runtime reported an unknown obligation: o",
                "Ruby decision d reported 3 condition values, expected 2",
                "no Supercov-hooked Ruby interpreter ran: the test command did not start Ruby 3.3+ with Supercov's RUBYOPT hook (RUBYOPT may be cleared by the command, or the runner is not Ruby)",
                "the Ruby run produced no test outcomes; Supercov measures Ruby through RSpec, Minitest, test-unit and Cucumber",
                "Supercov measures Ruby 3.3 or newer; the test command ran Ruby 3.2.0",
            ]
        );
    }

    /// A phase the runtime entered and the runner never reported failed,
    /// whichever it was; a worker named after the process record is the
    /// one its records belong to; skipped and errored outcomes are kept.
    #[test]
    fn phases_never_reported_and_outcomes_of_every_kind_are_kept() {
        use serde_json::json;
        let source = "def f(a)\n  a\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let directory = temporary("unreported-phases");
        fs::write(
            directory.join("main.7.a.mmap"),
            transport(&[
                json!({"t":"process","v":1,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
                json!({"t":"worker","worker":"w1"}),
                json!({"t":"phase","ctx":1,"at":1,"worker":"w1","test":"T#test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":statement.id}),
                json!({"t":"outcome","worker":"w1","test":"T#test_a","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest","tags":[]}),
                json!({"t":"phase","ctx":2,"at":2,"worker":"w1","test":"T#test_a","retry":0,"phase":"teardown"}),
                json!({"t":"hit","ctx":2,"id":statement.id}),
                json!({"t":"phase","ctx":3,"at":3,"worker":"w1","test":"T#test_b","retry":0,"phase":"setup"}),
                json!({"t":"hit","ctx":3,"id":statement.id}),
                json!({"t":"outcome","worker":"w1","test":"T#test_c","retry":0,"phase":"call","outcome":"skipped","xfail":false,"runner":"minitest"}),
                json!({"t":"outcome","worker":"w1","test":"T#test_d","retry":0,"phase":"call","outcome":"error","xfail":false,"runner":"minitest"}),
                json!({"t":"exit","at":9}),
            ]),
        )
        .unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let result = |test: &str| {
            run.request
                .raw_results
                .iter()
                .find(|raw| raw.test == test)
                .unwrap_or_else(|| panic!("{test}"))
        };
        let phase = |test: &str, kind: &str| {
            result(test)
                .phases
                .iter()
                .find(|phase| phase.kind == kind)
                .map(|phase| (phase.status.clone(), phase.error.is_some()))
        };
        assert_eq!(
            phase("T#test_a", "teardown"),
            Some((Some("failed".into()), true))
        );
        assert_eq!(
            phase("T#test_b", "setup"),
            Some((Some("failed".into()), true))
        );
        assert_eq!(result("T#test_c").status.as_deref(), Some("skipped"));
        assert_eq!(result("T#test_d").status.as_deref(), Some("failed"));
        fs::remove_dir_all(&directory).unwrap();
    }
}
