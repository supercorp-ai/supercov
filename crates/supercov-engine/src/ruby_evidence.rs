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
use crate::hits::Hits;
use std::sync::Arc;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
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
        DecisionSnapshot, ExecutionScope, ExitCodeInput, PersistedCoverageModel, RawTestResult,
        RuntimeSnapshot, TestProvenance,
    },
    evidence_archive::EvidenceArchiveEntry,
};

pub const RUBY_EVIDENCE_VERSION: u32 = 2;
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

fn ruby_runner(runner: &str) -> bool {
    matches!(
        runner,
        RSPEC_RUNNER | MINITEST_RUNNER | TEST_UNIT_RUNNER | CUCUMBER_RUNNER
    )
}

use crate::interned::FastMap;
use crate::ruby_instrumenter::RubyProbePlan;
use crate::ruby_probes::{Probes, Proven, Stored, Vector};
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
    /// A test attempt, which boundaries and outcomes name by its number from
    /// here on: they follow each other from 0 in each file.
    Test {
        n: usize,
        worker: String,
        test: String,
        retry: usize,
    },
    /// How each phase of an attempt ended: its outcome, and whether it was
    /// expected to fail.
    Outcome {
        n: usize,
        phases: Vec<(String, String, bool)>,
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
    /// Names for the numbers `hits` records use, in order from `first`: the
    /// runtime writes each id once per process and a number after that.
    Ids {
        first: usize,
        names: Vec<String>,
    },
    /// Evaluations one context saw condition by condition, of decisions too
    /// long for a boundary's numbers ([`Stored::read_evaluation`]).
    Evaluations {
        ctx: u64,
        k: Vec<String>,
    },
    /// One context's hits since the last boundary, by number.
    Hits {
        ctx: u64,
        n: Vec<usize>,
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

impl Identity {
    // The leading fields in the derived order, before the phase.
    fn attempt(&self) -> (&String, &String, usize) {
        (&self.worker, &self.test, self.retry)
    }
}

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

#[derive(Debug, Clone, Default)]
struct Observations {
    /// Hits, as places in the evidence's `names`, repeats included: turned
    /// into ids once, when the phase's snapshot is built.
    hits: Vec<u32>,
    /// Decision vectors, as places in the evidence's `vectors`, alike.
    vectors: Vec<u32>,
    /// Infection probe outcomes, by site.
    values: BTreeMap<String, BTreeSet<String>>,
}

impl Observations {
    fn move_to(self, into: &mut Self) {
        into.hits.extend(self.hits);
        into.vectors.extend(self.vectors);
        for (id, outcomes) in self.values {
            into.values.entry(id).or_default().extend(outcomes);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RuntimeLimitation {
    id: String,
    reason: String,
    file: Option<String>,
    obligation: Option<String>,
}

/// Everything the run's phases saw of one kind, each once with its number:
/// the ids hit, or the decisions' vectors.
#[derive(Debug)]
struct Numbered<T> {
    places: FastMap<T, u32>,
}

impl<T> Default for Numbered<T> {
    fn default() -> Self {
        Self {
            places: FastMap::default(),
        }
    }
}

impl<T: Eq + std::hash::Hash> Numbered<T> {
    fn place(&mut self, seen: T) -> u32 {
        let next = self.places.len() as u32;
        *self.places.entry(seen).or_insert(next)
    }
}

type Names = Numbered<String>;
type Vectors = Numbered<(String, Vector)>;

/// What a stored number or an observed id proves, as places in the evidence's
/// `names` and `vectors`: worked out once, then added to each phase that saw
/// it.
#[derive(Debug, Default)]
struct Noted {
    hits: Vec<u32>,
    vectors: Vec<u32>,
}

impl Noted {
    fn add_to(&self, observations: &mut Observations) {
        observations.hits.extend_from_slice(&self.hits);
        observations.vectors.extend_from_slice(&self.vectors);
    }
}

/// The plan the run's processes measured by, with what each number they stored
/// and each id they named has been found to prove.
struct Reading<'a> {
    probes: Probes<'a>,
    /// By number, one more than its place in `numbered`; 0 where no process
    /// stored it yet. The numbers a run stores lie far apart.
    numbers: Vec<u32>,
    numbered: Vec<Noted>,
    ids: FastMap<String, Noted>,
    /// By [`Stored::numbered_evaluation`].
    evaluations: FastMap<u64, Noted>,
}

impl<'a> Reading<'a> {
    fn new(plan: &'a RubyProbePlan) -> Self {
        Self {
            probes: Probes::new(plan),
            numbers: Vec::new(),
            numbered: Vec::new(),
            ids: FastMap::default(),
            evaluations: FastMap::default(),
        }
    }

    /// What storing `number` proves; `None` when no probe stores it.
    fn number(&mut self, number: u32, evidence: &mut Evidence) -> Option<&Noted> {
        let number = number as usize;
        if self.numbers.get(number).is_none_or(|place| *place == 0) {
            // The plan's, so never past its last probe.
            let noted = self.proven(&Stored::Number(number as u64), evidence)?;
            if self.numbers.len() <= number {
                self.numbers.resize(number + 1, 0);
            }
            self.numbered.push(noted);
            self.numbers[number] = self.numbered.len() as u32;
        }
        Some(&self.numbered[self.numbers[number] as usize - 1])
    }

    /// What the evaluation `number` stands for proves; `None` when no
    /// decision has it.
    fn evaluation(&mut self, number: u64, evidence: &mut Evidence) -> Option<&Noted> {
        if !self.evaluations.contains_key(&number) {
            let noted = self.proven(&Stored::numbered_evaluation(number)?, evidence)?;
            self.evaluations.insert(number, noted);
        }
        Some(&self.evaluations[&number])
    }

    /// What storing `stored` proves; `None` when no probe stores it.
    fn proven(&self, stored: &Stored, evidence: &mut Evidence) -> Option<Noted> {
        let proven = self.probes.proven(stored)?;
        if let Some(decision) = &proven.inconsistent {
            let limitation = RuntimeLimitation {
                id: INCONSISTENT_LIMITATION.into(),
                reason: "observed condition values do not evaluate to the observed outcome".into(),
                file: None,
                obligation: Some(decision.clone()),
            };
            if !evidence.limitations.contains(&limitation) {
                evidence.limitations.push(limitation);
            }
        }
        Some(noted(proven, evidence))
    }

    /// What observing `id` proves: itself, and all the plan says it implies.
    fn id(&mut self, id: &str, evidence: &mut Evidence) -> &Noted {
        if !self.ids.contains_key(id) {
            let noted = noted(self.probes.implied_by(id), evidence);
            self.ids.insert(id.to_owned(), noted);
        }
        &self.ids[id]
    }
}

fn noted(proven: Proven, evidence: &mut Evidence) -> Noted {
    let names = &mut evidence.names;
    let vectors = &mut evidence.vectors;
    Noted {
        hits: proven.hits.into_iter().map(|id| names.place(id)).collect(),
        vectors: proven
            .vectors
            .into_iter()
            .map(|vector| vectors.place(vector))
            .collect(),
    }
}

/// A decision's evaluation whose condition values do not give its outcome.
const INCONSISTENT_LIMITATION: &str = "ruby-decision-vector-inconsistent";

#[derive(Debug, Default)]
struct Evidence {
    names: Names,
    vectors: Vectors,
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

/// A run's evidence, read on from what was `followed` while its suite ran.
fn read_evidence_directory(
    directory: &Path,
    run_id: &str,
    plan: &RubyProbePlan,
    followed: Option<Followed<'_>>,
) -> Result<Evidence, RubyEvidenceError> {
    // fault-site: ruby-evidence.read-evidence-directory
    let mut files = match fs::read_dir(directory) {
        Ok(entries) => entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(RubyEvidenceError::Io(error.to_string())),
    };
    files.sort_by_key(|entry| entry.file_name());
    if let Some(evidence) = followed.and_then(|followed| followed.finish(&files, run_id)) {
        return Ok(evidence);
    }
    let mut read = Followed::new(plan, String::new());
    for entry in &files {
        read.file = ProcessFile::default();
        read.finish_file(entry, run_id)?;
    }
    Ok(read.evidence)
}

/// What the process that runs a suite's tests had recorded when it was last
/// looked at.
pub struct Followed<'a> {
    reading: Reading<'a>,
    evidence: Evidence,
    file: ProcessFile,
}

/// How often a running suite's evidence is looked at.
const FOLLOWING: std::time::Duration = std::time::Duration::from_millis(20);
/// How much of it is taken at once.
const FOLLOWED_AT_ONCE: u64 = 256 * 1024;

impl<'a> Followed<'a> {
    fn new(plan: &'a RubyProbePlan, name: String) -> Self {
        Self {
            reading: Reading::new(plan),
            evidence: Evidence::default(),
            file: ProcessFile::new(name),
        }
    }

    /// Reads the records of a suite in `directory` as they come, until
    /// `ended` hangs up, so that little is left to read once it has: those of
    /// the process that runs its tests, which others may start (`rake`) or be
    /// started by. None where anything is not as expected: what this does not
    /// return is read after the suite, which then says what is wrong with it.
    pub fn follow(
        directory: &Path,
        run_id: &str,
        plan: &'a RubyProbePlan,
        ended: std::sync::mpsc::Receiver<std::convert::Infallible>,
    ) -> Option<Self> {
        let mut watched = BTreeSet::new();
        let mut following = Vec::<(Self, std::fs::File)>::new();
        let mut found = false;
        while ended.recv_timeout(FOLLOWING) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            if !found {
                // What cannot be opened is left to be read after the suite.
                let entries = std::fs::read_dir(directory).into_iter().flatten().flatten();
                let new = entries.filter(|entry| watched.insert(entry.file_name()));
                following.extend(new.filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let file = std::fs::File::open(entry.path()).ok();
                    file.map(|file| (Self::new(plan, name), file))
                }));
            }
            for (followed, file) in &mut following {
                followed.take(file, run_id)?;
            }
            let tests = |(followed, _): &(Self, _)| !followed.file.attempts.is_empty();
            if !found && let Some(at) = following.iter().position(tests) {
                following = vec![following.swap_remove(at)];
                found = true;
            }
        }
        following.pop().map(|(followed, _)| followed)
    }

    /// Reads the rest, and what the suite's other processes recorded: none
    /// where one of them ran tests too, or says something is not measured.
    /// Those are to be read in the order of their names.
    fn finish(mut self, files: &[std::fs::DirEntry], run_id: &str) -> Option<Evidence> {
        let (own, others) = files
            .iter()
            .partition::<Vec<_>, _>(|entry| entry.file_name() == *self.file.name);
        self.finish_file(own.first()?, run_id).ok()?;
        let limitations = self.evidence.limitations.len();
        for other in others {
            self.file = ProcessFile::default();
            self.finish_file(other, run_id).ok()?;
            if !self.file.attempts.is_empty() || self.evidence.limitations.len() != limitations {
                return None;
            }
        }
        Some(self.evidence)
    }

    /// Reads what is left of a process's file.
    fn finish_file(
        &mut self,
        entry: &std::fs::DirEntry,
        run_id: &str,
    ) -> Result<(), RubyEvidenceError> {
        // A listed name is one component, never `.` or `..`: it cannot
        // reach outside the directory.
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| RubyEvidenceError::UnsafeEntry("<non-utf8>".into()))?;
        if !name.ends_with(".mmap") {
            return Err(RubyEvidenceError::UnsafeEntry(name));
        }
        let path = entry.path();
        // fault-site: ruby-evidence.read-evidence-directory.metadata
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        if !metadata.file_type().is_file() {
            return Err(RubyEvidenceError::UnsafeEntry(name));
        }
        // fault-site: ruby-evidence.read-evidence-directory.open
        let file = fs::open(&path).map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        // The file is immutable from Supercov's perspective after the wrapped
        // interpreter has exited. No mutable alias is created while this map
        // is alive.
        let contents =
            crate::fault::io("ruby-evidence-map", std::io::ErrorKind::Other, || unsafe {
                MmapOptions::new().map(&file)
            })
            .map_err(|error| RubyEvidenceError::Io(error.to_string()))?;
        self.file.name = name;
        self.file
            .read_to_end(&contents, run_id, &mut self.reading, &mut self.evidence)
    }

    /// Reads the records that are whole.
    fn take(&mut self, file: &mut std::fs::File, run_id: &str) -> Option<()> {
        let mut header = [0; TRANSPORT_HEADER_SIZE];
        let read = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| file.read_exact(&mut header));
        // A process that has not written its header has no records yet.
        if read.is_err() || checked_u64(&header, 32) == 0 {
            return Some(());
        }
        self.file.crc32 = checked_u32(&header, 8) == TRANSPORT_VERSION;
        self.file.pid = checked_u64(&header, 32);
        self.file.cursor = self.file.cursor.max(TRANSPORT_HEADER_SIZE);
        loop {
            let mut contents = Vec::new();
            // Of what cannot be read there is nothing whole.
            let _ = file
                .seek(SeekFrom::Start(self.file.cursor as u64))
                .and_then(|_| file.take(FOLLOWED_AT_ONCE).read_to_end(&mut contents));
            contents.truncate(whole_records(&contents, self.file.crc32));
            if contents.is_empty() {
                return Some(());
            }
            self.file
                .read(&contents, run_id, &mut self.reading, &mut self.evidence)
                .ok()?;
        }
    }
}

/// How much of `contents` is records written to their end. A record's commit
/// byte is written last, but another process may see it before the rest: one
/// whose bytes are not all as they should be is still to come.
fn whole_records(contents: &[u8], crc32: bool) -> usize {
    let mut rest = contents;
    while let Some(after) = after_whole_record(rest, crc32) {
        rest = after;
    }
    contents.len() - rest.len()
}

/// What follows the record that `contents` starts with, if that is whole.
fn after_whole_record(contents: &[u8], crc32: bool) -> Option<&[u8]> {
    let (header, rest) = contents.split_first_chunk::<TRANSPORT_RECORD_HEADER_SIZE>()?;
    let length = checked_u32(header, 4) as usize;
    let (record, rest) = rest.split_at_checked(length.next_multiple_of(8))?;
    let (payload, padding) = record.split_at(length);
    let whole = header[0] == 1
        && transport_checksum(crc32, payload) == checked_u32(header, 8)
        && padding.iter().all(|byte| *byte == 0);
    whole.then_some(rest)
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

/// The kind of a record that holds a [`Boundary`] rather than JSON.
const BOUNDARY: u8 = 1;

/// What a context stored since its last boundary, and what ended it.
struct Boundary<'a> {
    context: u64,
    /// The phase that starts here: its context (0 for none), when, the
    /// attempt it belongs to and which of its phases it is.
    starting: u64,
    at: i64,
    attempt: usize,
    phase: u32,
    /// Whether it is the context's first assertion that ends it: what the
    /// context stored up to here is the assertion's evidence too.
    asserted: bool,
    /// Eight bytes each ([`Stored::numbered_evaluation`]).
    evaluations: &'a [u8],
    /// The probes' numbers, as [`next_number`] reads them.
    numbers: &'a [u8],
}

impl<'a> Boundary<'a> {
    fn read(payload: &'a [u8]) -> Option<Self> {
        let (fields, rest) = payload.split_first_chunk::<36>()?;
        let marks = checked_u32(fields, 28);
        let evaluations = (checked_u32(fields, 32) as usize).saturating_mul(8);
        let (evaluations, numbers) = rest.split_at_checked(evaluations)?;
        Some(Self {
            context: checked_u64(fields, 0),
            starting: checked_u64(fields, 8),
            at: checked_u64(fields, 16) as i64,
            attempt: checked_u32(fields, 24) as usize,
            phase: marks & 3,
            asserted: marks & 4 != 0,
            evaluations,
            numbers,
        })
    }
}

/// Take the next of the numbers Ruby's `pack("U*")` wrote: UTF-8's form, in
/// its first definition, whose six bytes hold 31 bits.
fn next_number(bytes: &mut &[u8]) -> Option<u32> {
    let (&first, rest) = bytes.split_first()?;
    let more = match first {
        0..=0x7f => {
            *bytes = rest;
            return Some(u32::from(first));
        }
        0xc0..=0xdf => 1,
        0xe0..=0xef => 2,
        0xf0..=0xf7 => 3,
        0xf8..=0xfb => 4,
        0xfc..=0xfd => 5,
        _ => return None,
    };
    let (followed, rest) = rest.split_at_checked(more)?;
    let first = u32::from(first) & (0x3f >> more);
    let number = followed.iter().try_fold(first, |number, byte| {
        (byte & 0xc0 == 0x80).then(|| number << 6 | u32::from(byte & 0x3f))
    })?;
    *bytes = rest;
    Some(number)
}

/// One process's records, and what the ones read so far say of the next.
#[derive(Default)]
struct ProcessFile {
    name: String,
    crc32: bool,
    /// Where the next record is, and how many came before it.
    cursor: usize,
    record_index: usize,
    contexts: BTreeMap<u64, Identity>,
    /// What each call phase recorded so far, kept until its first assertion
    /// marker moves it to the phase's assertion identity.
    before_assertion: BTreeMap<u64, Observations>,
    process_worker: Option<String>,
    /// The attempts the file named, by number.
    attempts: Vec<(String, String, usize)>,
    /// The process's id names, by the number its `hits` records use.
    interned: Vec<String>,
    /// The process its header names, whether it said it started, and whether
    /// that it ended.
    pid: u64,
    started: bool,
    reported: bool,
}

impl ProcessFile {
    fn new(name: String) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }

    /// Reads the rest of the file's `contents`, all of them.
    fn read_to_end(
        &mut self,
        contents: &[u8],
        run_id: &str,
        reading: &mut Reading<'_>,
        evidence: &mut Evidence,
    ) -> Result<(), RubyEvidenceError> {
        let name = self.name.as_str();
        let invalid_transport = |reason: &str| RubyEvidenceError::InvalidTransport {
            file: name.into(),
            reason: reason.into(),
        };
        // Its process was killed between creating it and writing the header:
        // nothing was recorded. Any other file's first byte is not zero.
        if contents.iter().all(|byte| *byte == 0) {
            return Ok(());
        }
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
        if declared_capacity < TRANSPORT_HEADER_SIZE as u64
            || declared_capacity > contents.len() as u64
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
        self.crc32 = transport_u32(contents, 8) == Some(TRANSPORT_VERSION);
        self.pid = transport_pid;
        self.cursor = self.cursor.max(TRANSPORT_HEADER_SIZE);
        self.read(&contents[self.cursor..], run_id, reading, evidence)?;
        // Ruby reads Coverage's own result in the `at_exit` that writes this
        // record, so a process that never wrote one -- killed with a signal it
        // could not catch, or left through `exit!` -- took everything it had
        // observed since its last test boundary with it. Nothing outside that
        // process can recover the counters or say which lines they were, so the
        // run declares the gap instead of reporting those lines as merely
        // uncovered. A declared limitation blocks completeness, which is the
        // honest answer: coverage measured here is a floor, not a total.
        if self.started && !self.reported {
            let pid = self.pid;
            evidence.limitations.push(RuntimeLimitation {
            id: "ruby-process-did-not-report".into(),
            reason: format!(
                "an interpreter process (pid {pid}) ended without reporting, so line, branch and method observations it made after its last test boundary are missing; a process killed with SIGKILL, or one that left through exit!, cannot flush them"
            ),
            file: None,
            obligation: None,
        });
        }
        Ok(())
    }

    /// Reads the records `contents`, the file's from the cursor on, begins
    /// with.
    fn read(
        &mut self,
        contents: &[u8],
        run_id: &str,
        reading: &mut Reading<'_>,
        evidence: &mut Evidence,
    ) -> Result<(), RubyEvidenceError> {
        let Self {
            name,
            crc32,
            cursor: file_cursor,
            record_index,
            contexts,
            before_assertion,
            process_worker,
            attempts,
            interned,
            pid: transport_pid,
            started,
            reported,
        } = self;
        let name = name.as_str();
        let start = *file_cursor;
        let mut cursor = 0;
        while cursor + TRANSPORT_RECORD_HEADER_SIZE <= contents.len() {
            let commit = contents[cursor];
            if commit == 0 {
                // Payload bytes can exist after a killed writer, but an absent
                // commit byte makes that frame and every later zeroed frame inert.
                break;
            }
            *record_index += 1;
            let line_number = *record_index;
            let invalid = |reason: &str| RubyEvidenceError::InvalidRecord {
                file: name.into(),
                line: line_number,
                reason: reason.into(),
            };
            let kind = contents[cursor + 1];
            if commit != 1
                || kind > BOUNDARY
                || contents[cursor + 2..cursor + 4] != [0, 0]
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
            if transport_checksum(*crc32, payload) != expected_checksum {
                return Err(invalid("payload checksum does not match"));
            }
            // Add what one context saw to what it, and its assertion if it has
            // made none yet, observed.
            let note = |ctx: u64,
                        seen: Observations,
                        evidence: &mut Evidence,
                        before_assertion: &mut BTreeMap<u64, Observations>| {
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before.hits.extend_from_slice(&seen.hits);
                    before.vectors.extend_from_slice(&seen.vectors);
                }
                seen.move_to(observations(
                    evidence,
                    contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?);
                Ok::<_, RubyEvidenceError>(())
            };
            if kind == BOUNDARY {
                let boundary =
                    Boundary::read(payload).ok_or_else(|| invalid("a boundary is cut short"))?;
                let ctx = boundary.context;
                let mut seen = Observations::default();
                for evaluation in boundary.evaluations.chunks_exact(8) {
                    reading
                        .evaluation(checked_u64(evaluation, 0), evidence)
                        .ok_or_else(|| invalid("an evaluation cannot be read"))?
                        .add_to(&mut seen);
                }
                let mut numbers = boundary.numbers;
                while !numbers.is_empty() {
                    next_number(&mut numbers)
                        .and_then(|number| reading.number(number, evidence))
                        .ok_or_else(|| invalid("a number names no probe of the plan"))?
                        .add_to(&mut seen);
                }
                // A context that stored nothing is no phase of the evidence.
                let nothing = boundary.evaluations.is_empty() && boundary.numbers.is_empty();
                if !nothing || ctx != 0 && !contexts.contains_key(&ctx) {
                    note(ctx, seen, evidence, before_assertion)?;
                }
                // Only a call phase's first assertion moves anything; a later
                // one, or one outside a call phase, is inert.
                if boundary.asserted
                    && let Some(before) = before_assertion.remove(&ctx)
                {
                    // A call phase's context is known from where it started.
                    let identity = &contexts[&ctx];
                    let asserted = evidence
                        .per_identity
                        .entry(Identity {
                            phase: "assertion".into(),
                            ..identity.clone()
                        })
                        .or_default();
                    before.move_to(asserted);
                }
                if boundary.starting != 0 {
                    let phase = match boundary.phase {
                        1 => "setup",
                        2 => "call",
                        3 => "teardown",
                        _ => return Err(invalid("unknown test phase")),
                    };
                    let (worker, test, retry) = attempts
                        .get(boundary.attempt)
                        .cloned()
                        .ok_or_else(|| invalid("a phase belongs to no test named before it"))?;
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
                        phase: phase.into(),
                    };
                    if identity.worker.starts_with(REQUEST_WORKER) {
                        evidence.requests.push((
                            identity.clone(),
                            boundary.at,
                            line_number,
                            name.to_owned(),
                            process_worker.as_deref().unwrap_or("main").to_owned(),
                        ));
                    } else {
                        if identity.phase == "call" {
                            before_assertion.insert(boundary.starting, Observations::default());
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
                    contexts.insert(boundary.starting, identity);
                }
                cursor = next_cursor;
                *file_cursor = start + cursor;
                continue;
            }
            let record: Record = serde_json::from_slice(payload).map_err(|error| {
                RubyEvidenceError::InvalidRecord {
                    file: name.into(),
                    line: line_number,
                    reason: error.to_string(),
                }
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
                    if pid != *transport_pid {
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
                    *started = true;
                    *process_worker = Some(worker);
                }
                Record::Worker { worker } => *process_worker = Some(worker),
                Record::Lines { mode } => {
                    if mode != "exact" {
                        evidence.first_sighting = true;
                    }
                }
                Record::Test {
                    n,
                    worker,
                    test,
                    retry,
                } => {
                    if n != attempts.len() {
                        return Err(invalid(
                            "tests must be numbered in the order they are named",
                        ));
                    }
                    if test.trim().is_empty() || worker.trim().is_empty() {
                        return Err(invalid("phase identity must name a worker and test"));
                    }
                    attempts.push((worker, test, retry));
                }
                Record::Outcome {
                    n,
                    phases,
                    runner,
                    file,
                    tags,
                    title,
                } => {
                    for (phase, outcome, _) in &phases {
                        if !matches!(phase.as_str(), "setup" | "call" | "teardown") {
                            return Err(invalid("unknown test outcome phase"));
                        }
                        if !matches!(
                            outcome.as_str(),
                            "passed" | "failed" | "skipped" | "rerun" | "error"
                        ) {
                            return Err(invalid("unknown test outcome"));
                        }
                    }
                    if !matches!(
                        runner.as_str(),
                        RSPEC_RUNNER | MINITEST_RUNNER | TEST_UNIT_RUNNER | CUCUMBER_RUNNER
                    ) {
                        return Err(invalid("unknown Ruby test runner"));
                    }
                    let key = attempts
                        .get(n)
                        .cloned()
                        .ok_or_else(|| invalid("an outcome belongs to no test named before it"))?;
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
                    let outcomes = evidence.outcomes.entry(key).or_default();
                    phases.into_iter().for_each(|(phase, outcome, xfail)| {
                        fold_outcome(outcomes, phase, outcome, xfail);
                    });
                }
                Record::Evaluations { ctx, k } => {
                    let mut seen = Observations::default();
                    k.iter().try_for_each(|text| {
                        Stored::read_evaluation(text)
                            .and_then(|evaluation| reading.proven(&evaluation, evidence))
                            .map(|noted| noted.add_to(&mut seen))
                            .ok_or_else(|| invalid("an evaluation cannot be read"))
                    })?;
                    note(ctx, seen, evidence, before_assertion)?;
                }
                Record::Ids { first, names } => {
                    if first != interned.len() {
                        return Err(invalid("id names must continue where the last ones ended"));
                    }
                    interned.extend(names);
                }
                Record::Hits { ctx, n } => {
                    let mut seen = Observations::default();
                    for number in n {
                        let id = interned
                            .get(number)
                            .ok_or_else(|| invalid("hit number has no name"))?;
                        reading.id(id, evidence).add_to(&mut seen);
                    }
                    note(ctx, seen, evidence, before_assertion)?;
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
                        contexts,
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
                Record::Exit { .. } => *reported = true,
            }
            cursor = next_cursor;
            *file_cursor = start + cursor;
        }
        Ok(())
    }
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
    id_for_phase(
        run,
        &identity.worker,
        &identity.test,
        identity.retry,
        &identity.phase,
    )
}

fn id_for_phase(run: &str, worker: &str, test: &str, retry: usize, phase: &str) -> String {
    stable_id(
        "ruby-phase",
        &[run, worker, test, &retry.to_string(), phase],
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
    lines: BTreeMap<&'a str, (String, usize)>,
    sources: BTreeMap<&'a str, &'a str>,
}

impl<'a> ManifestIndex<'a> {
    fn new(manifest: &'a CoverageManifest) -> Self {
        let mut lines = BTreeMap::new();
        let mut sources = BTreeMap::new();
        manifest.points.iter().for_each(|point| {
            lines.insert(point.id.as_str(), (point.file.clone(), point.line));
            sources.insert(point.id.as_str(), point.source.as_str());
        });
        manifest.decisions.iter().for_each(|decision| {
            lines.insert(decision.id.as_str(), (decision.file.clone(), decision.line));
            sources.insert(decision.id.as_str(), decision.source.as_str());
        });
        manifest.branches.iter().for_each(|branch| {
            lines.insert(branch.id.as_str(), (branch.file.clone(), branch.line));
            sources.insert(branch.id.as_str(), branch.source.as_str());
        });
        Self { lines, sources }
    }
}

/// What the run's phases saw of one kind, in order, worked out once for every
/// phase: the phases see the same few thousand over and over.
struct Ordered<'a, T> {
    /// Each one's rank, by its place in [`Numbered`].
    ranks: Vec<u32>,
    /// By rank.
    seen: Vec<&'a T>,
}

impl<'a, T: Ord> Ordered<'a, T> {
    fn new(numbered: &'a Numbered<T>) -> Self {
        let mut ordered = numbered.places.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        let mut ranks = vec![0; ordered.len()];
        for (rank, (_, place)) in ordered.iter().enumerate() {
            ranks[**place as usize] = rank as u32;
        }
        Self {
            ranks,
            seen: ordered.into_iter().map(|(seen, _)| seen).collect(),
        }
    }

    /// The ranks of those at `places`, in order, each once.
    fn ranks(&self, places: &[u32]) -> Vec<u32> {
        let ranks = places.iter().map(|place| self.ranks[*place as usize]);
        // A phase often visits much of the project. Mark these ranks once
        // unless scanning the table would touch more words than we saw.
        if places.len() < self.ranks.len().div_ceil(64) {
            let mut ranks = ranks.collect::<Vec<_>>();
            ranks.sort_unstable();
            ranks.dedup();
            return ranks;
        }
        let mut seen = crate::hits::Marks::new(self.ranks.len());
        for rank in ranks {
            seen.mark(rank);
        }
        seen.ordered()
    }
}

/// Refuse a run that hit something the manifest does not have. Its decisions
/// are the plan's, which is built with the manifest.
fn known(manifest: &CoverageManifest, names: &Names) -> Result<(), RubyEvidenceError> {
    let points = manifest.points.iter().map(|point| point.id.as_str());
    let alternatives = manifest
        .branches
        .iter()
        .flat_map(|branch| branch.alternatives.iter().map(|alt| alt.id.as_str()));
    let known = points
        .chain(alternatives)
        .collect::<rustc_hash::FxHashSet<_>>();
    names
        .places
        .keys()
        .find(|name| !known.contains(name.as_str()))
        .map_or(Ok(()), |unknown| {
            Err(RubyEvidenceError::UnknownObligation(unknown.clone()))
        })
}

/// The ids of hits, in order, and which of them each place in [`Names`] is.
struct OrderedNames<'a> {
    order: Ordered<'a, String>,
    names: Arc<[String]>,
}

impl<'a> OrderedNames<'a> {
    fn new(names: &'a Names) -> Self {
        let order = Ordered::new(names);
        Self {
            names: order.seen.iter().copied().cloned().collect(),
            order,
        }
    }
}

fn snapshot(
    names: &OrderedNames<'_>,
    vectors: &Ordered<'_, (String, Vector)>,
    observations: &Observations,
    phase: &str,
) -> RuntimeSnapshot {
    let mut decisions = Vec::<DecisionSnapshot>::new();
    for rank in vectors.ranks(&observations.vectors) {
        let (id, (values, outcome)) = vectors.seen[rank as usize];
        let vector = McdcVector {
            values: values.clone(),
            outcome: *outcome,
        };
        match decisions.last_mut() {
            Some(last) if last.id == *id => last.vectors.push(vector),
            _ => decisions.push(DecisionSnapshot {
                id: id.clone(),
                vectors: vec![vector],
            }),
        }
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
    RuntimeSnapshot {
        decisions,
        hits: Hits::at(&names.names, names.order.ranks(&observations.hits)),
        events: Vec::new(),
        logicals: Vec::new(),
        comparisons,
        phase_id: Some(phase.into()),
    }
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
#[allow(clippy::too_many_arguments)]
pub fn build_ruby_frontend_run(
    manifest: &CoverageManifest,
    plan: &RubyProbePlan,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
    followed: Option<Followed<'_>>,
) -> Result<RubyFrontendRun, RubyEvidenceError> {
    let mut evidence = read_evidence_directory(evidence_directory, run_id, plan, followed)?;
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
#[allow(clippy::too_many_arguments)]
pub fn build_ruby_server_run(
    manifest: &CoverageManifest,
    plan: &RubyProbePlan,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
    served: &[ServedTest],
) -> Result<RubyFrontendRun, RubyEvidenceError> {
    let mut evidence = read_evidence_directory(evidence_directory, run_id, plan, None)?;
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
        observations.move_to(into);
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
        vectors,
        ..
    } = evidence;
    let attribution = if first_sighting {
        crate::coverage_report::ATTRIBUTION_PARTIAL
    } else {
        crate::coverage_report::ATTRIBUTION_EXACT
    };
    let mut manifest = manifest.clone();
    known(&manifest, &names)?;
    // Only a limitation is looked up in it, which most runs have none of.
    let index = std::cell::LazyCell::new(|| ManifestIndex::new(&manifest));
    let names = OrderedNames::new(&names);
    let vectors = Ordered::new(&vectors);

    // Both maps are ordered by worker, test and retry. Walk them together,
    // keeping observations for attempts that never reported an outcome.
    let observations = per_identity.iter().collect::<Vec<_>>();
    let mut groups = observations
        .chunk_by(|(a, _), (b, _)| a.attempt() == b.attempt())
        .peekable();
    let mut unfinished = Vec::new();
    let see = |id: &str, observations: &Observations| snapshot(&names, &vectors, observations, id);
    let observed_runners = outcomes
        .keys()
        .map(|attempt| runners.get(attempt).expect("an outcome names its runner"))
        .cloned()
        .collect::<BTreeSet<_>>();
    // Each attempt's result stands alone: they are built side by side.
    let attempts = outcomes
        .into_iter()
        .map(|(attempt, mut outcomes)| {
            let key = (&attempt.0, &attempt.1, attempt.2);
            while let Some(group) = groups.next_if(|group| group[0].0.attempt() < key) {
                unfinished.push(group);
            }
            let identities = groups
                .next_if(|group| group[0].0.attempt() == key)
                .unwrap_or_default();
            outcomes.sort_by_key(|(phase, _, _)| match phase.as_str() {
                "setup" => 0,
                "call" => 1,
                _ => 2,
            });
            (attempt, outcomes, identities)
        })
        .collect::<Vec<_>>();
    let mut raw_results =
        crate::threads::parallel_map(&attempts, |(attempt, outcomes, attempt_identities)| {
            let (worker, test, retry) = attempt;
            let retry = *retry;
            let runner = &runners[attempt];
            let mut phases = Vec::with_capacity(outcomes.len() + 1);
            let mut runtime = Vec::with_capacity(attempt_identities.len());
            outcomes
                .iter()
                .enumerate()
                .for_each(|(position, (phase_name, outcome, xfail))| {
                    let id = id_for_phase(run_id, worker, test, retry, phase_name);
                    if let Some((_, observations)) = attempt_identities
                        .iter()
                        .find(|(candidate, _)| candidate.phase == *phase_name)
                    {
                        runtime.push(see(&id, observations));
                    }
                    phases.push(CoveragePhase {
                        id,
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
                    if phase_name != "call" {
                        return;
                    }
                    // What the test recorded before its first assertion is that
                    // assertion's evidence, linked when the phase passed outright:
                    // a failed, skipped or expected-to-fail phase witnessed nothing.
                    if let Some((identity, observations)) = attempt_identities
                        .iter()
                        .find(|(candidate, _)| candidate.phase == "assertion")
                    {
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
                        runtime.push(see(&id, observations));
                    }
                });
            // A phase the runtime entered but the runner never reported (the worker
            // died inside it) is a failed phase with its evidence kept.
            for (identity, observations) in *attempt_identities {
                // An assertion belongs to the call that reported it.
                let phase = match identity.phase.as_str() {
                    "assertion" => "call",
                    name => name,
                };
                if !outcomes.iter().any(|(name, _, _)| name == phase) {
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
                    runtime.push(see(&id, observations));
                }
            }
            let status = if phases.iter().any(|phase| phase.error.is_some()) {
                "failed".into()
            } else {
                attempt_status(outcomes)
            };
            let test_file = test_files
                .get(attempt)
                .and_then(|path| relative(root, path))
                .or_else(|| test.split("::").next().map(str::to_owned));
            RawTestResult {
                duration_ms: None,
                span: None,
                test_id: Some(test.clone()),
                scope: Some(scope(run_id, worker, test, retry)),
                test: test.clone(),
                // What the runner named, as the project names it. A runner
                // identity is not a path, so the old derivation stays only as a
                // fallback for an adapter that cannot name the file.
                test_file: test_file.clone(),
                title: test_titles
                    .get(attempt)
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
                    let tags = test_tags.get(attempt).cloned().unwrap_or_default();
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
            }
        });
    // Phases with observations whose test never produced any outcome at all
    // (for example a worker killed during its first phase).
    let default_observed = observed_runners
        .iter()
        .next()
        .map_or(RSPEC_RUNNER, String::as_str)
        .to_owned();
    for identities in unfinished.into_iter().chain(groups) {
        let (worker, test, retry) = identities[0].0.attempt();
        let runner = default_observed.clone();
        let mut phases = Vec::new();
        let mut runtime = Vec::new();
        identities
            .iter()
            .enumerate()
            .for_each(|(position, (identity, observations))| {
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
                runtime.push(see(&id, observations));
            });
        // Only an outcome names a test's file, and this test reported none.
        let test_file = test.split("::").next().map(str::to_owned);
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(test.clone()),
            scope: Some(scope(run_id, worker, test, retry)),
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
        // A decision's values are seen with its outcome, which is a hit.
        if observations.hits.is_empty() && observations.values.is_empty() {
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
            runtime: vec![snapshot(&names, &vectors, observations, &phase)],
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

    /// The plan of one file's obligations.
    fn plan_of(obligations: &crate::ruby_instrumenter::RubyFileObligations) -> RubyProbePlan {
        RubyProbePlan {
            probes: obligations.probes.clone(),
            files: [("lib/m.rb".to_owned(), obligations.plan.clone())].into(),
            ..Default::default()
        }
    }

    /// The record of an evaluation of the file's first decision.
    fn evaluated(
        obligations: &crate::ruby_instrumenter::RubyFileObligations,
        ctx: u64,
        digits: &str,
        outcome: u8,
    ) -> serde_json::Value {
        let (key, _) = obligations
            .probes
            .iter()
            .find(|(_, target)| {
                matches!(
                    target,
                    crate::ruby_instrumenter::ProbeTarget::Decision { .. }
                )
            })
            .unwrap();
        json!({"t":"evaluations","ctx":ctx,"k":[format!("{key}:{digits}:{outcome}")]})
    }

    pub(crate) fn transport(records: &[serde_json::Value]) -> Vec<u8> {
        transport_of(true, records)
    }

    /// A boundary's payload.
    fn boundary(
        [context, starting, at]: [u64; 3],
        [attempt, marks]: [u32; 2],
        evaluations: &[u64],
        numbers: &[u8],
    ) -> Vec<u8> {
        let mut payload = [context, starting, at].map(u64::to_le_bytes).concat();
        payload.extend(
            [attempt, marks, evaluations.len() as u32]
                .map(u32::to_le_bytes)
                .concat(),
        );
        payload.extend(evaluations.iter().flat_map(|one| one.to_le_bytes()));
        payload.extend(numbers);
        payload
    }

    /// `numbers` as Ruby's `pack("U*")` writes them.
    fn packed(numbers: impl IntoIterator<Item = u32>) -> Vec<u8> {
        numbers
            .into_iter()
            .flat_map(|number| char::from_u32(number).unwrap().to_string().into_bytes())
            .collect()
    }

    /// A transport checksummed with CRC-32 (version 2) or FNV-1a (1). A phase
    /// (`phase`) and an outcome (`outcome`) name their test themselves here;
    /// an assertion (`assert`) and a context's numbers (`numbers`) are
    /// boundaries of their own.
    fn transport_of(crc32: bool, records: &[serde_json::Value]) -> Vec<u8> {
        let mut body = Vec::new();
        let mut named = 0;
        let mut attempts = 0;
        let mut attempt = |record: &serde_json::Value, body: &mut Vec<u8>| {
            let test = json!({"t":"test","n":attempts,"worker":record["worker"],"test":record["test"],"retry":record["retry"]});
            body.extend(frame(crc32, test.to_string().as_bytes()));
            attempts += 1;
            attempts - 1
        };
        let bounded = |payload: Vec<u8>| {
            let mut frame = frame(crc32, &payload);
            frame[1] = BOUNDARY;
            frame
        };
        for record in records {
            let ctx = record["ctx"].as_u64().unwrap_or_default();
            named += record["names"].as_array().map_or(0, Vec::len);
            match record["t"].as_str() {
                // An id hit, named as it is.
                Some("hit") => {
                    let ids = json!({"t":"ids","first":named,"names":[record["id"]]});
                    let hits = json!({"t":"hits","ctx":record["ctx"],"n":[named]});
                    named += 1;
                    body.extend(frame(crc32, ids.to_string().as_bytes()));
                    body.extend(frame(crc32, hits.to_string().as_bytes()));
                }
                Some("numbers") => {
                    let numbers = record["n"].as_array().unwrap();
                    let numbers = packed(numbers.iter().map(|n| n.as_u64().unwrap() as u32));
                    body.extend(bounded(boundary([ctx, 0, 0], [0, 0], &[], &numbers)));
                }
                // A boundary as it is.
                Some("boundary") => {
                    let bytes = serde_json::from_value::<Vec<u8>>(record["bytes"].clone());
                    body.extend(bounded(bytes.unwrap()));
                }
                Some("assert") => {
                    body.extend(bounded(boundary([ctx, 0, 0], [0, 4], &[], &[])));
                }
                Some("phase") => {
                    let number = attempt(record, &mut body);
                    let phase = ["setup", "call", "teardown"]
                        .iter()
                        .position(|phase| record["phase"] == *phase)
                        .map_or(0, |at| at as u32 + 1);
                    let at = record["at"].as_u64().unwrap_or_default();
                    body.extend(bounded(boundary([0, ctx, at], [number, phase], &[], &[])));
                }
                Some("outcome") if record["n"].is_null() => {
                    let mut outcome = record.clone();
                    let fields = outcome.as_object_mut().unwrap();
                    fields.insert("n".into(), attempt(record, &mut body).into());
                    for name in ["worker", "test", "retry"] {
                        fields.remove(name);
                    }
                    let [phase, ended, xfail] = ["phase", "outcome", "xfail"]
                        .map(|name| fields.remove(name).unwrap_or_default());
                    fields.insert("phases".into(), json!([[phase, ended, xfail]]));
                    body.extend(frame(crc32, outcome.to_string().as_bytes()));
                }
                _ => body.extend(frame(crc32, record.to_string().as_bytes())),
            }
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
        let process = serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]});
        let exit = serde_json::json!({"t":"exit","at":9});
        let valid = transport(&[process.clone(), exit.clone()]);
        // A runtime that could not load zlib checksums with FNV-1a, and says
        // so by its version; a record checksummed the other way is refused.
        let fnv = transport_of(false, &[process.clone(), exit.clone()]);
        let read = |bytes: &[u8]| match ProcessFile::new("main.7.a.mmap".into()).read_to_end(
            bytes,
            "run-1",
            &mut Reading::new(&RubyProbePlan::default()),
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
        // One its process was killed before writing the header of holds
        // zeros, or no bytes at all.
        assert_eq!(read(&[]), "accepted");
        assert_eq!(read(&vec![0; valid.len()]), "accepted");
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":8,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        let other_run = transport(&[
            serde_json::json!({"t":"process","v":2,"run":"run-2","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        for (bytes, reason) in [
            (set(0, b"X"), "header or version does not match"),
            (set(0, &[0; 64]), "header or version does not match"),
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
        let read = |records: &[serde_json::Value]| match ProcessFile::new("main.7.a.mmap".into())
            .read_to_end(
                &transport(records),
                "run-1",
                &mut Reading::new(&RubyProbePlan::default()),
                &mut Evidence::default(),
            ) {
            Ok(()) => "accepted".to_owned(),
            Err(error) => error.to_string(),
        };
        let ok = process("3.4.1", 2);
        assert_eq!(read(std::slice::from_ref(&ok)), "accepted");
        let phase = |ctx: u64, phase: &str, worker: &str, test: &str| json!({"t":"phase","ctx":ctx,"at":1,"worker":worker,"test":test,"retry":0,"phase":phase});
        let outcome = |phase: &str, outcome: &str, runner: &str| json!({"t":"outcome","worker":"main","test":"T","retry":0,"phase":phase,"outcome":outcome,"xfail":false,"runner":runner});
        for (records, said) in [
            (
                vec![process("3.4.1", 1)],
                "unsupported Ruby evidence version 1",
            ),
            (vec![process("3.2.9", 2)], "the test command ran Ruby 3.2.9"),
            (vec![process("3", 2)], "the test command ran Ruby 3"),
            (vec![process("x.y", 2)], "the test command ran Ruby x.y"),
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
                vec![ok.clone(), json!({"t":"evaluations","ctx":0,"k":["0"]})],
                "an evaluation cannot be read",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"evaluations","ctx":0,"k":["0:13:0"]}),
                ],
                "an evaluation cannot be read",
            ),
            (
                vec![
                    ok.clone(),
                    json!({"t":"evaluations","ctx":0,"k":["0:12:1"]}),
                ],
                "an evaluation cannot be read",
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
                vec![ok.clone(), json!({"t":"numbers","ctx":3,"n":[]})],
                "context 3",
            ),
            (
                vec![ok.clone(), json!({"t":"evaluations","ctx":3,"k":[]})],
                "context 3",
            ),
            (
                vec![ok.clone(), json!({"t":"numbers","ctx":0,"n":[7]})],
                "a number names no probe of the plan",
            ),
        ] {
            let got = read(&records);
            assert!(got.contains(said), "{said}: {got}");
        }
        let raw = |bytes: Vec<u8>| json!({"t":"boundary","bytes":bytes});
        let named = json!({"t":"test","n":0,"worker":"main","test":"T","retry":0});
        for (records, said) in [
            (
                vec![json!({"t":"test","n":1,"worker":"main","test":"T","retry":0})],
                "tests must be numbered in the order they are named",
            ),
            (
                vec![json!({"t":"outcome","n":0,"phases":[],"runner":"rspec"})],
                "an outcome belongs to no test named before it",
            ),
            (
                vec![raw(boundary([0, 1, 5], [0, 2], &[], &[]))],
                "a phase belongs to no test named before it",
            ),
            (
                vec![named.clone(), raw(boundary([0, 1, 5], [0, 0], &[], &[]))],
                "unknown test phase",
            ),
            (
                vec![raw(boundary([0, 0, 0], [0, 0], &[], &[])[..35].to_vec())],
                "a boundary is cut short",
            ),
            (
                vec![raw(boundary([0, 0, 0], [0, 0], &[7], &[])[..43].to_vec())],
                "a boundary is cut short",
            ),
            // An evaluation of a decision the plan does not have, and one
            // whose condition was neither true, false nor left out.
            (
                vec![raw(boundary([0, 0, 0], [0, 0], &[7], &[]))],
                "an evaluation cannot be read",
            ),
            (
                vec![raw(boundary([0, 0, 0], [0, 0], &[3 << 33], &[]))],
                "an evaluation cannot be read",
            ),
        ] {
            let got = read(&[vec![ok.clone()], records].concat());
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
    fn numbers_are_read_as_ruby_packs_them() {
        // `[0, 0x7f, 0x80, ...].pack("U*")`.
        let packed = b"\x00\x7f\xc2\x80\xe0\xa0\x80\xf0\x90\x80\x80\xf8\x88\x80\x80\x80\xfc\x84\x80\x80\x80\x80\xfd\xbf\xbf\xbf\xbf\xbf";
        let mut rest = packed.as_slice();
        let read = std::iter::from_fn(|| next_number(&mut rest)).collect::<Vec<_>>();
        assert_eq!(
            read,
            [
                0,
                0x7f,
                0x80,
                0x800,
                0x1_0000,
                0x20_0000,
                0x400_0000,
                0x7fff_ffff
            ]
        );
        assert!(rest.is_empty());
        // One that starts inside another, or as none does, or is cut short,
        // or goes on as none does.
        for bytes in [b"\x80".as_slice(), b"\xfe\x80", b"\xe0\xa0", b"\xc2\x41"] {
            assert_eq!(next_number(&mut &*bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn a_transport_too_short_or_with_bad_frame_bytes_is_refused() {
        let valid = transport(&[
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
        ]);
        let read = |bytes: &[u8]| match ProcessFile::new("main.7.a.mmap".into()).read_to_end(
            bytes,
            "run-1",
            &mut Reading::new(&RubyProbePlan::default()),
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
            (set(65, &[2]), "commit marker or reserved bytes are invalid"),
            (set(65, &[BOUNDARY]), "a boundary is cut short"),
            (set(66, &[1]), "commit marker or reserved bytes are invalid"),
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
            read_evidence_directory(&directory, "run-1", &RubyProbePlan::default(), None)
        };
        let head = [
            json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["x.rb"]}),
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
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["child.rb"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"MTest#test_x","retry":0,"phase":"call"}),
            serde_json::json!({"t":"hit","ctx":1,"id":statement.id}),
            serde_json::json!({"t":"outcome","worker":"main","test":"MTest#test_x","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest"}),
        ];

        let killed = temporary("killed");
        fs::write(killed.join("main.7.a.mmap"), transport(&base)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &plan_of(&obligations),
            &killed,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
            &plan_of(&obligations),
            &reported,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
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
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(root),
            None,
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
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
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            1,
            Path::new(""),
            None,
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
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
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
                .flat_map(|snapshot| snapshot.hits.iter().map(str::to_owned))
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
                serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["test.rb"]}),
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
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None,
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
                .flat_map(|snapshot| snapshot.hits.iter().map(str::to_owned))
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
        let statement = obligations
            .manifest
            .points
            .iter()
            .find(|point| point.kind == PointKind::Statement)
            .unwrap();
        let directory = temporary("join");
        let records = [
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["rspec"]}),
            serde_json::json!({"t":"hit","ctx":0,"id":statement.id}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
            evaluated(&obligations, 1, "22", 1),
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
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
    fn joins_phases_across_workers_retries_and_missing_results() {
        let manifest = build_ruby_obligations("lib/m.rb", b"x = 1\n", &mut 0)
            .unwrap()
            .manifest;
        let mut evidence = Evidence {
            interpreters: 1,
            ..Evidence::default()
        };
        // Same name throughout. Unfinished attempts sort before, between and
        // after the reported ones. One outcome has no observations at all.
        for (worker, retry) in [("a", 0), ("a", 1), ("b", 0), ("b", 1), ("d", 0)] {
            evidence.per_identity.insert(
                Identity {
                    worker: worker.into(),
                    test: "same".into(),
                    retry,
                    phase: "call".into(),
                },
                Observations::default(),
            );
        }
        for (worker, retry) in [("a", 1), ("b", 1), ("c", 0)] {
            let key = (worker.to_owned(), "same".to_owned(), retry);
            evidence.runners.insert(key.clone(), MINITEST_RUNNER.into());
            evidence
                .outcomes
                .insert(key, vec![("call".into(), "passed".into(), false)]);
        }
        let run =
            build_from_evidence(evidence, &manifest, "run-1", "now", 1, Path::new("")).unwrap();
        let results = &run.request.raw_results;
        assert_eq!(results.len(), 6);
        for (result, (worker, retry, status, count)) in results.iter().zip([
            ("a", 1, "passed", 1),
            ("b", 1, "passed", 1),
            ("c", 0, "passed", 0),
            ("a", 0, "failed", 1),
            ("b", 0, "failed", 1),
            ("d", 0, "failed", 1),
        ]) {
            assert_eq!(result.scope, Some(scope("run-1", worker, "same", retry)));
            assert_eq!(result.status.as_deref(), Some(status));
            assert_eq!(result.runtime.len(), count);
            assert_eq!(result.phases.len(), 1);
            let id = id_for_phase("run-1", worker, "same", retry, "call");
            assert_eq!(result.phases[0].id, id);
            for observed in &result.runtime {
                assert_eq!(observed.phase_id.as_ref(), Some(&id));
            }
        }
    }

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
                serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"]}),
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
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None,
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
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.10","executable":"ruby","argv":["rspec"]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
            outcome("setup"),
            outcome("call"),
            outcome("teardown"),
            serde_json::json!({"t":"exit","at":9}),
        ];
        fs::write(directory.join("main.7.a.mmap"), transport(&records)).unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None
            ),
            Err(RubyEvidenceError::NoInterpreter)
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    /// What a phase saw is given in order and once, a decision's vectors
    /// together.
    #[test]
    fn orders_sparse_and_dense_phases_across_word_boundaries() {
        let mut places = Numbered::default();
        for n in (0..257).rev() {
            places.place(n);
        }
        let order = Ordered::new(&places);
        assert!(order.ranks(&[]).is_empty());
        assert_eq!(order.ranks(&[256, 0, 256, 193]), [0, 63, 256]);
        assert_eq!(
            order.ranks(&[193, 128, 192, 256, 0, 193, 128, 1]),
            [0, 63, 64, 128, 255, 256]
        );
    }

    #[test]
    fn a_snapshot_holds_each_thing_seen_once() {
        let mut names = Names::default();
        let mut vectors = Vectors::default();
        let vector = |id: &str, value| (id.to_owned(), (vec![Some(value)], value));
        let observations = Observations {
            hits: ["b", "a", "b"].map(|id| names.place(id.into())).into(),
            vectors: [vector("e", true), vector("d", true), vector("d", false)]
                .map(|vector| vectors.place(vector))
                .into(),
            ..Default::default()
        };
        let seen = snapshot(
            &OrderedNames::new(&names),
            &Ordered::new(&vectors),
            &observations,
            "p",
        );
        assert_eq!(seen.hits, ["a", "b"]);
        let decisions = seen
            .decisions
            .iter()
            .map(|decision| (decision.id.as_str(), decision.vectors.len()))
            .collect::<Vec<_>>();
        assert_eq!(decisions, [("d", 2), ("e", 1)]);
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
        let read = |directory: &Path| match read_evidence_directory(
            directory,
            "run-1",
            &RubyProbePlan::default(),
            None,
        ) {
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
        // A transport that cannot be looked at, opened or mapped.
        let directory = base.join("unmapped");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("a.mmap"), b"").unwrap();
        for fault in [
            "fs.symlink_metadata#ruby-evidence.read-evidence-directory.metadata",
            "fs.open#ruby-evidence.read-evidence-directory.open",
            "ruby-evidence-map",
        ] {
            let refused = crate::fault::during(fault, || read(&directory));
            assert!(refused.starts_with("Io"), "{fault}: {refused}");
        }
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
        let test = "spec/m_spec.rb[1:1]";
        let records = vec![
            serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"}),
            serde_json::json!({"t":"lines","mode":"exact"}),
            serde_json::json!({"t":"ids","first":0,"names":[statement]}),
            serde_json::json!({"t":"hits","ctx":0,"n":[0]}),
            serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":test,"retry":0,"phase":"call"}),
            serde_json::json!({"t":"assert","ctx":1}),
            serde_json::json!({"t":"hit","ctx":1,"id":statement}),
            evaluated(&obligations, 1, "22", 1),
            serde_json::json!({"t":"limitation","id":"ruby-iseq-unmapped","reason":"no ranges","file":"lib/m.rb"}),
            serde_json::json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
            serde_json::json!({"t":"exit","at":9}),
        ];
        let build = |records: &[serde_json::Value]| {
            let directory = temporary("damaged-fields");
            fs::write(directory.join("main.7.a.mmap"), transport(records)).unwrap();
            let built = build_ruby_frontend_run(
                &obligations.manifest,
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None,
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
        let process = serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"});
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
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None,
            );
            assert!(
                matches!(built, Err(RubyEvidenceError::UnknownObligation(ref id)) if id == "rb:unknown"),
                "{label}: {:?}",
                built.err()
            );
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// A suite's records read as they come are what is read of them after it,
    /// however much of them had come; and a suite of two processes, one whose
    /// file is not what it should be, and one that never recorded are left to
    /// be read after it.
    #[test]
    fn a_running_suite_is_followed_to_what_is_read_after_it() {
        let directory = temporary("followed");
        let path = directory.join("main.7.a.mmap");
        let plan = RubyProbePlan::default();
        let mut records = vec![
            json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["x.rb"]}),
            json!({"t":"ids","first":0,"names":["a","b"]}),
        ];
        for index in 0..4000 {
            records.push(json!({"t":"test","n":index,"worker":"main","test":format!("T#test_{index}"),"retry":0}));
            records.push(json!({"t":"hits","ctx":0,"n":[index % 2]}));
        }
        records.push(json!({"t":"exit","at":9}));
        let all = transport(&records);
        assert!(all.len() as u64 > FOLLOWED_AT_ONCE);
        let after = |followed: Option<Followed<'_>>| {
            read_evidence_directory(&directory, "run-1", &plan, followed)
                .map(|evidence| format!("{evidence:?}"))
        };
        // Follows until `cut` bytes are read, or for a few looks where it is
        // to read none.
        let follow = |run: &str| {
            let (running, ended) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                let (directory, plan) = (&directory, &plan);
                let following = crate::threads::spawn_scoped(scope, move || {
                    Followed::follow(directory, run, plan, ended)
                });
                std::thread::sleep(FOLLOWING * 10);
                drop(running);
                following.join().unwrap()
            })
        };
        assert!(follow("run-1").is_none());
        for cut in [
            0,
            40,
            TRANSPORT_HEADER_SIZE,
            TRANSPORT_HEADER_SIZE + 30,
            all.len() / 2,
            all.len(),
        ] {
            let mut written = all[..cut].to_vec();
            written.resize(all.len(), 0);
            std::fs::write(&path, &written).unwrap();
            let followed = follow("run-1").unwrap();
            assert!(
                followed.file.cursor <= cut.max(TRANSPORT_HEADER_SIZE),
                "{cut}"
            );
            assert!(cut < all.len() || followed.file.cursor == cut);
            std::fs::write(&path, &all).unwrap();
            assert_eq!(after(Some(followed)).unwrap(), after(None).unwrap());
        }
        // Another run's records, which the reading after the suite refuses.
        assert!(follow("run-2").is_none());
        // Beside a process that starts the suite's, or that it starts: it is
        // the suite's that is followed. Not where both run tests, or the
        // other never said it ended.
        let other = directory.join("main.1.a.mmap");
        let started = json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rake"]});
        let named = json!({"t":"ids","first":0,"names":["b","c"]});
        let hits = json!({"t":"hits","ctx":0,"n":[1, 0]});
        let exit = json!({"t":"exit","at":9});
        let test = json!({"t":"test","n":0,"worker":"main","test":"T#test_other","retry":0});
        for (records, alone) in [
            (vec![started.clone(), named, hits, exit.clone()], true),
            (vec![started.clone()], false),
            (vec![started, test, exit], false),
        ] {
            std::fs::write(&other, transport(&records)).unwrap();
            let mut files = std::fs::read_dir(&directory)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            files.sort_by_key(|entry| entry.file_name());
            let followed = follow("run-1").unwrap();
            assert!(!followed.file.attempts.is_empty());
            assert_eq!(followed.finish(&files, "run-1").is_some(), alone);
            let read = |followed| {
                let evidence =
                    read_evidence_directory(&directory, "run-1", &plan, followed).unwrap();
                let mut hits = evidence.background["main"]
                    .hits
                    .iter()
                    .map(|at| {
                        evidence
                            .names
                            .places
                            .iter()
                            .find(|(_, place)| *place == at)
                            .unwrap()
                            .0
                            .clone()
                    })
                    .collect::<Vec<_>>();
                hits.sort_unstable();
                (
                    hits,
                    evidence.interpreters,
                    evidence.limitations,
                    evidence.first_sighting,
                )
            };
            assert_eq!(read(follow("run-1")), read(None));
        }
        // Where the suite's file is gone or damaged, or another is no
        // evidence, it is the reading after the suite that says so.
        std::fs::remove_file(&other).unwrap();
        let listed = || {
            std::fs::read_dir(&directory)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert!(follow("run-1").unwrap().finish(&[], "run-1").is_none());
        std::fs::write(directory.join("note.txt"), "x").unwrap();
        let followed = follow("run-1").unwrap();
        assert!(followed.finish(&listed(), "run-1").is_none());
        std::fs::remove_file(directory.join("note.txt")).unwrap();
        let mut damaged = all.clone();
        damaged.truncate(all.len() / 2);
        std::fs::write(&path, &damaged).unwrap();
        let followed = follow("run-1").unwrap();
        assert!(followed.finish(&listed(), "run-1").is_none());
        fs::remove_dir_all(directory).unwrap();
    }

    /// Only records written to their end are read of a running suite: not one
    /// without its header, its commit byte, its payload, or with bytes that
    /// are not yet what they will be.
    #[test]
    fn a_record_is_whole_once_all_its_bytes_are_there() {
        let record = frame(true, b"{\"t\":\"x\"}");
        let payload = TRANSPORT_RECORD_HEADER_SIZE;
        assert!(record.len() > payload + 9, "it is padded");
        assert_eq!(whole_records(&record, true), record.len());
        let twice = record.repeat(2);
        assert_eq!(whole_records(&twice, true), twice.len());
        assert_eq!(whole_records(&twice[..twice.len() - 1], true), record.len());
        assert_eq!(whole_records(&record[..payload - 1], true), 0);
        for (at, byte) in [(0, 0), (payload, 0), (record.len() - 1, 1)] {
            let mut changed = record.clone();
            changed[at] = byte;
            assert_eq!(whole_records(&changed, true), 0, "{at}");
        }
    }

    /// The same evaluation met again proves what it proved at first.
    #[test]
    fn an_evaluation_is_read_once_and_credited_each_time() {
        let source = b"def f(a, b)\n  1 if a && b\nend\n";
        let obligations = build_ruby_obligations("lib/m.rb", source, &mut 0).unwrap();
        let record = evaluated(&obligations, 0, "22", 1);
        let text = record["k"][0].as_str().unwrap();
        let key = text.split(':').next().unwrap().parse::<u64>().unwrap();
        let number = key | 1 << 32 | 0b1010 << 33;
        let read = |evaluations: &[&[u64]]| {
            let mut records = vec![
                json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["x.rb"]}),
            ];
            records.extend(evaluations.iter().map(|evaluations| {
                json!({"t":"boundary","bytes":boundary([0, 0, 0], [0, 0], evaluations, &[])})
            }));
            let plan = plan_of(&obligations);
            let mut evidence = Evidence::default();
            ProcessFile::new("main.7.a.mmap".into())
                .read_to_end(
                    &transport(&records),
                    "run-1",
                    &mut Reading::new(&plan),
                    &mut evidence,
                )
                .unwrap();
            let background = &evidence.background["main"];
            let sorted = |places: Vec<u32>| BTreeSet::from_iter(places);
            (
                sorted(background.hits.to_vec()),
                sorted(background.vectors.to_vec()),
            )
        };
        let once = read(&[&[number]]);
        assert!(!once.1.is_empty());
        assert_eq!(read(&[&[number, number], &[number]]), once);
    }

    #[test]
    fn a_transport_without_a_process_record_declares_no_lost_process() {
        let mut evidence = Evidence::default();
        ProcessFile::new("main.7.a.mmap".into())
            .read_to_end(
                &transport(&[serde_json::json!({"t":"exit","at":9})]),
                "run-1",
                &mut Reading::new(&RubyProbePlan::default()),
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
                serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.4.1","executable":"ruby","argv":["rspec"],"lines":"exact"}),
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
                &plan_of(&obligations),
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                None,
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
        // Values that do not give the outcome are said once for a decision,
        // however many of its evaluations have them, and nothing else is.
        let mut wrong = evaluated(&obligations, 0, "12", 1);
        let again = evaluated(&obligations, 0, "11", 1);
        let texts = wrong["k"].as_array_mut().unwrap();
        texts.push(again["k"][0].clone());
        let wrong = run("inconsistent-background", wrong);
        assert_eq!(wrong.request.raw_results.len(), 1);
        let said = &wrong.request.manifest.limitations;
        let said = said
            .iter()
            .filter(|limitation| limitation["id"] == INCONSISTENT_LIMITATION);
        assert_eq!(said.count(), 1);
        // A vector alone is something observed.
        let vectors = run("vector-background", evaluated(&obligations, 0, "10", 0));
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
                serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.3.6","executable":"ruby","argv":["rspec"]}),
                serde_json::json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call"}),
                serde_json::json!({"t":"phase","ctx":2,"at":6,"worker":REQUEST_WORKER,"test":"1","retry":0,"phase":"call"}),
                serde_json::json!({"t":"hit","ctx":2,"id":statement}),
                // A value the request's code compared goes with its hits.
                serde_json::json!({"t":"ids","first":1,"names":["a.rb:1:1-1:2#nil"]}),
                serde_json::json!({"t":"cmps","ctx":2,"n":[1],"o":[1]}),
                serde_json::json!({"t":"outcome","worker":"main","test":"spec/m_spec.rb[1:1]","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"rspec"}),
                serde_json::json!({"t":"exit","at":9}),
            ]),
        )
        .unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
                serde_json::json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"3.3.6","executable":"ruby","argv":["puma"]}),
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
            &plan_of(&obligations),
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
                &plan_of(&obligations),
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
                json!({"t":"process","v":2,"run":"run-1","pid":7,"worker":"main","ruby":"4.0.6","executable":"ruby","argv":["x.rb"]}),
                json!({"t":"worker","worker":"w1"}),
                json!({"t":"phase","ctx":1,"at":1,"worker":"w1","test":"T#test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":statement.id}),
                json!({"t":"outcome","worker":"w1","test":"T#test_a","retry":0,"phase":"call","outcome":"passed","xfail":false,"runner":"minitest","tags":[]}),
                json!({"t":"phase","ctx":2,"at":2,"worker":"w1","test":"T#test_a","retry":0,"phase":"teardown"}),
                json!({"t":"hit","ctx":2,"id":statement.id}),
                json!({"t":"phase","ctx":3,"at":3,"worker":"w1","test":"T#test_b","retry":0,"phase":"setup"}),
                json!({"t":"hit","ctx":3,"id":statement.id}),
                // Its call never ended.
                json!({"t":"phase","ctx":4,"at":4,"worker":"w1","test":"T#test_e","retry":0,"phase":"setup"}),
                json!({"t":"outcome","worker":"w1","test":"T#test_e","retry":0,"phase":"setup","outcome":"passed","xfail":false,"runner":"minitest"}),
                json!({"t":"phase","ctx":5,"at":5,"worker":"w1","test":"T#test_e","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":5,"id":statement.id}),
                json!({"t":"outcome","worker":"w1","test":"T#test_c","retry":0,"phase":"call","outcome":"skipped","xfail":false,"runner":"minitest"}),
                json!({"t":"outcome","worker":"w1","test":"T#test_d","retry":0,"phase":"call","outcome":"error","xfail":false,"runner":"minitest"}),
                json!({"t":"exit","at":9}),
            ]),
        )
        .unwrap();
        let run = build_ruby_frontend_run(
            &obligations.manifest,
            &plan_of(&obligations),
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            None,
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
        assert_eq!(
            phase("T#test_e", "test"),
            Some((Some("failed".into()), true))
        );
        assert_eq!(result("T#test_c").status.as_deref(), Some("skipped"));
        assert_eq!(result("T#test_d").status.as_deref(), Some("failed"));
        fs::remove_dir_all(&directory).unwrap();
    }
}
