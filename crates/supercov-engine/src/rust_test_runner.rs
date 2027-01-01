//! Stable Cargo/libtest execution for the owned Rust frontend.
//!
//! Source preparation happens in an isolated workspace. For `cargo test`,
//! Cargo builds each test artifact once and every libtest case then runs in a
//! process of its own with an evidence directory of its own, so attribution
//! is exact by construction; doctests run through `rust_owned_doctests`, with
//! this program standing in for rustdoc. For `cargo nextest run`, nextest
//! keeps its own scheduling and retries and this program serves as its target
//! runner (`rust_owned_nextest`), recording each attempt it launches.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use crate::hits::Hits;
use crate::interned::{FastMap, FastSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::Write,
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use serde::Deserialize;
use supercov_contracts::{
    AttributionPrecision, ExecutionModel, FrontendAttribution, FrontendLimitation,
    FrontendLimitationScope, FrontendRunDeclaration, FrontendRunnerDeclaration,
    LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::{
    coverage_analysis::McdcVector,
    coverage_report::{
        AttemptEvents, CoverageManifest, CoverageModelDeclaration, CoveragePhase,
        CoverageReportRequest, DecisionSnapshot, EventRef, ExecutionScope, ExitCodeInput,
        PersistedCoverageModel, RawTestResult, RuntimeEvent, RuntimeSnapshot, TestProvenance,
    },
    evidence_archive::EvidenceArchiveEntry,
    rust_project::PreparedRustProject,
    rust_runtime::{RustProbeObservation, read_rust_region_directory},
    rust_test_context::preflight_rust_test_contexts,
};

#[derive(Debug, Clone, PartialEq)]
pub struct RustFrontendRun {
    pub declaration: FrontendRunDeclaration,
    pub request: CoverageReportRequest,
    pub exit_code: i32,
    pub artifacts: usize,
    pub artifact_files: Vec<PathBuf>,
    pub build_ms: f64,
    pub execution_ms: f64,
}

fn result_path(index: usize) -> String {
    format!("results/{index:08}/mcdc.json")
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RustEventRuns<'a> {
    hits: RecordedHits<'a>,
    comparisons: &'a [crate::coverage_report::ComparisonSnapshot],
    event_runs: RustEventData<'a>,
}

/// A test's hits by name, or as the ids the archive holds once.
#[derive(Clone, Copy)]
struct Packing<'a> {
    packer: &'a crate::result_ids::Packer<'a>,
    previous: &'a std::cell::Cell<i64>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum RecordedHits<'a> {
    Named(&'a Hits),
    Packed(crate::result_ids::PackedHits<'a>),
}

impl<'a> RecordedHits<'a> {
    fn of(hits: &'a Hits, packing: Option<Packing<'a>>) -> Self {
        packing.map_or(Self::Named(hits), |Packing { packer, previous }| {
            Self::Packed(crate::result_ids::PackedHits {
                hits,
                packer,
                previous,
            })
        })
    }
}

#[derive(serde::Serialize, Default)]
struct RustEventData<'a> {
    phases: Vec<&'a str>,
    decisions: Vec<(&'a str, Vec<u64>)>,
    data: References,
    logicals: [u8; 0],
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum References {
    Plain(Vec<i64>),
    Packed(crate::result_ids::PackedEvents),
}

impl Default for References {
    fn default() -> Self {
        Self::Plain(Vec::new())
    }
}

// Use the existing event references. Preserve the sequence number of
// each event, including jumps when assertions from two threads interleave.
fn rust_event_runs<'a>(
    snapshot: &'a RuntimeSnapshot,
    phases: &'a [CoveragePhase],
    witnessed: &[EventRef],
    packing: Option<Packing<'a>>,
) -> Option<RustEventRuns<'a>> {
    if !snapshot.logicals.is_empty() || snapshot.phase_id.is_some() {
        return None;
    }
    let mut runs = RustEventData::default();
    let mut vectors = FastMap::default();
    let mut next = 0_i64;
    for decision in &snapshot.decisions {
        let mut keys = Vec::with_capacity(decision.vectors.len());
        for v in &decision.vectors {
            if v.values.len() > 30 {
                return None;
            }
            // Invert coverage_report::snapshot_vector. The leading 1
            // keeps trailing unevaluated operands in this ternary key.
            let key = v.values.iter().rev().fold(1_u64, |n, bit| {
                n * 3 + bit.map_or(0, |value| 1 + u64::from(value))
            });
            keys.push(key * 2 + u64::from(v.outcome));
            if witnessed.is_empty() {
                vectors.insert((decision.id.as_str(), v), !next);
            }
            next += 1;
        }
        runs.decisions.push((&decision.id, keys));
    }
    let mut previous = 0;
    let mut last_phase = None;
    runs.data = match packing {
        Some(_) if !witnessed.is_empty() => {
            References::Packed(crate::result_ids::PackedEvents::new(witnessed.len()))
        }
        _ => References::Plain(Vec::with_capacity(4 * witnessed.len())),
    };
    for event in witnessed {
        // Re-entering a phase starts another run, even when it was seen
        // earlier. Keep events in observation order across threads.
        let first = last_phase != Some(event.phase);
        if first {
            runs.phases.push(&phases[event.phase].id);
            last_phase = Some(event.phase);
        }
        let at = runs.phases.len() as i64 - 1;
        let delta = event.sequence - previous;
        previous = event.sequence;
        match &mut runs.data {
            References::Plain(data) => data.extend([delta, at, 1, event.reference]),
            References::Packed(data) => data.push(delta, at, event.reference, first),
        }
    }
    if !witnessed.is_empty() {
        return Some(RustEventRuns {
            hits: RecordedHits::of(&snapshot.hits, packing),
            comparisons: &snapshot.comparisons,
            event_runs: runs,
        });
    }
    let hits: FastMap<_, _> = snapshot
        .hits
        .iter()
        .enumerate()
        .map(|(i, id)| (id, i as i64))
        .collect();
    let mut phases = FastMap::default();
    let mut previous = 0;
    let mut data = Vec::with_capacity(4 * snapshot.events.len());
    for event in &snapshot.events {
        let id = event.id.as_str();
        let reference = match (
            event.event_type.as_str(),
            &event.vector,
            event.environment.as_str(),
        ) {
            ("hit", None, "server") => *hits.get(id)?,
            ("decision", Some(v), "server") => *vectors.get(&(id, v))?,
            _ => return None,
        };
        let phase = event.phase_id.as_deref().map_or(-1, |phase| {
            *phases.entry(phase).or_insert_with(|| {
                let at = runs.phases.len() as i64;
                runs.phases.push(phase);
                at
            })
        });
        data.extend([
            event.timestamp_ms.checked_sub(previous)?,
            phase,
            1,
            reference,
        ]);
        previous = event.timestamp_ms;
    }
    runs.data = References::Plain(data);
    Some(RustEventRuns {
        hits: RecordedHits::of(&snapshot.hits, packing),
        comparisons: &snapshot.comparisons,
        event_runs: runs,
    })
}

fn rust_archive_result(
    raw: &RawTestResult,
    witnessed: &[EventRef],
    packer: Option<&crate::result_ids::Packer<'_>>,
) -> Vec<u8> {
    let previous = std::cell::Cell::new(0);
    let packing = packer.map(|packer| Packing {
        packer,
        previous: &previous,
    });
    let Some(runtime) = raw
        .runtime
        .iter()
        .map(|snapshot| rust_event_runs(snapshot, &raw.phases, witnessed, packing))
        .collect::<Option<Vec<_>>>()
    else {
        // Native attempts with a wide vector already have their events
        // expanded by dense_regions. Public callers always supply full events.
        return packer.map_or_else(
            || serde_json::to_vec(raw).expect("plain data serializes"),
            |packer| packer.pack_result(raw),
        );
    };
    let result = crate::coverage_report::TestResultRecord {
        runtime,
        test_id: raw.test_id.clone(),
        scope: raw.scope.clone(),
        test: raw.test.clone(),
        test_file: raw.test_file.clone(),
        title: raw.title.clone(),
        retry: raw.retry,
        status: raw.status.clone(),
        expected_status: raw.expected_status.clone(),
        flaky: raw.flaky,
        provenance: raw.provenance.clone(),
        role: raw.role.clone(),
        attribution: raw.attribution.clone(),
        phases: &raw.phases,
        browser: raw.browser.clone(),
        server: raw.server.clone(),
        span: raw.span,
        duration_ms: raw.duration_ms,
    };
    packer.map_or_else(
        || serde_json::to_vec(&result).expect("plain data serializes"),
        |packer| packer.pack(&result, &previous),
    )
}

impl RustFrontendRun {
    pub fn archive_entries(&self) -> Vec<EvidenceArchiveEntry> {
        self.entries_with_events(&AttemptEvents::default())
    }

    pub(crate) fn entries_with_events(&self, events: &AttemptEvents) -> Vec<EvidenceArchiveEntry> {
        let model = PersistedCoverageModel::from_declaration(
            self.request
                .coverage_model
                .as_ref()
                .expect("Rust frontend always declares a coverage model"),
        )
        .expect("Rust coverage model is contract-valid");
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
        // Where the tests name the same ids over and over, the archive holds
        // each once: ripgrep's thousand tests wrote theirs a million times.
        let results = &self.request.raw_results;
        let ids = crate::result_ids::repeated(&self.request.manifest, results, events.count());
        let packer = ids
            .as_deref()
            .map(|ids| crate::result_ids::Packer::new(ids, results));
        entries.extend(ids.as_ref().map(|ids| EvidenceArchiveEntry {
            path: crate::result_ids::RESULT_IDS_ENTRY.into(),
            contents: serde_json::to_vec(ids).expect("plain data serializes"),
        }));
        let records = crate::threads::parallel_map(results, |raw| {
            rust_archive_result(raw, events.of(raw), packer.as_ref())
        });
        entries.extend(records.into_iter().enumerate().map(|(index, contents)| {
            EvidenceArchiveEntry {
                path: result_path(index),
                contents,
            }
        }));
        entries
    }
}

#[derive(Debug)]
pub enum RustTestRunnerError {
    UnsupportedCommand(String),
    Launch(String),
    CargoFailed(String),
    CargoJson(String),
    UnsafeArtifact(String),
    ListFailed(String),
    Probe(String),
    Context(String),
    UnknownProbe(String),
    InvalidVector {
        id: String,
        expected: usize,
        actual: usize,
    },
    Json(serde_json::Error),
    Io(String),
}

impl std::fmt::Display for RustTestRunnerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedCommand(reason) => formatter.write_str(reason),
            Self::Launch(reason) => {
                write!(formatter, "could not launch Rust test process: {reason}")
            }
            Self::CargoFailed(reason) => write!(formatter, "Cargo test build failed: {reason}"),
            Self::CargoJson(reason) => write!(formatter, "invalid Cargo JSON output: {reason}"),
            Self::UnsafeArtifact(path) => {
                write!(formatter, "Cargo emitted an unsafe test artifact: {path}")
            }
            Self::ListFailed(reason) => {
                write!(formatter, "could not enumerate Rust tests: {reason}")
            }
            Self::Probe(reason) => write!(formatter, "invalid Rust probe evidence: {reason}"),
            Self::Context(reason) => write!(formatter, "invalid Rust test context: {reason}"),
            Self::UnknownProbe(id) => write!(
                formatter,
                "Rust runtime emitted an unknown obligation: {id}"
            ),
            Self::InvalidVector {
                id,
                expected,
                actual,
            } => write!(
                formatter,
                "Rust decision {id} emitted vector width {actual}; expected {expected}"
            ),
            Self::Json(error) => write!(formatter, "could not encode Rust evidence: {error}"),
            Self::Io(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for RustTestRunnerError {}

impl From<serde_json::Error> for RustTestRunnerError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    target: Option<CargoArtifactTarget>,
    #[serde(default)]
    profile: Option<CargoArtifactProfile>,
    executable: Option<PathBuf>,
    manifest_path: Option<PathBuf>,
    #[serde(default)]
    fresh: bool,
}

#[derive(Debug, Deserialize)]
struct CargoArtifactTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct CargoArtifactProfile {
    test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
struct TestArtifact {
    /// Cargo runs a target with harness=false as a single program. It
    /// need not understand libtest's --list or --exact.
    custom: bool,
    executable: PathBuf,
    name: String,
    kind: String,
    source: String,
    /// Where Cargo runs the binary: the directory of its package's manifest.
    /// tokio's `basic_fs` reads `Cargo.toml` from there.
    package_directory: PathBuf,
}

#[derive(Debug, Clone)]
struct ProcessTask {
    ordinal: usize,
    artifact_index: usize,
    test_index: usize,
    artifact: TestArtifact,
    test: String,
    directory: PathBuf,
}

#[derive(Debug)]
struct ProcessOutcome {
    task: ProcessTask,
    output: Output,
    exit: i32,
    /// How long the test's process ran, launch to exit: what a CI splitter
    /// balances parts by.
    duration_ms: u64,
}

/// A line of a test process's standard output shown while it runs without
/// capture: libtest's frame of each one-test process (`running 1 test`, its
/// `test result:` and the blank lines around them) is the run's to report,
/// once, and not each process's.
fn shown_without_capture(line: &[u8]) -> bool {
    let text = String::from_utf8_lossy(line);
    let text = text.trim();
    !(text.is_empty()
        || text
            .strip_prefix("running ")
            .is_some_and(|count| count.ends_with(" test") || count.ends_with(" tests"))
        || text.starts_with("test result: "))
}

/// A command line split the way POSIX `sh` splits a script's: quotes group,
/// `''` and `""` are an empty word, and inside double quotes a backslash
/// escapes only `$`, `` ` ``, `"`, `\` and a newline.
pub(crate) fn shell_words(value: &str) -> Result<Vec<String>, RustTestRunnerError> {
    let mut words = Vec::new();
    let mut current = String::new();
    // A word can be empty (`''`), so whether one has begun is its own fact.
    let mut started = false;
    let mut quote = None;
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => current.push(character),
            (Some(_), '\\') => match characters.peek() {
                // A backslash before a line break continues the line.
                Some('\n') => {
                    characters.next();
                }
                Some('$' | '`' | '"' | '\\') => {
                    current.extend(characters.next());
                }
                Some(_) => current.push('\\'),
                None => quote = Some('\\'),
            },
            (Some(_), _) => current.push(character),
            (None, '\\') => match characters.next() {
                Some('\n') => {}
                Some(escaped) => {
                    current.push(escaped);
                    started = true;
                }
                None => quote = Some('\\'),
            },
            (None, '\'' | '"') => {
                quote = Some(character);
                started = true;
            }
            (None, _) if character.is_whitespace() => {
                if std::mem::take(&mut started) {
                    words.push(std::mem::take(&mut current));
                }
            }
            (None, _) => {
                current.push(character);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "the expanded Cargo command contains an incomplete quote or escape".into(),
        ));
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

fn executable_name(value: &str) -> &str {
    Path::new(value)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(value)
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CargoTestInvocation {
    pub program: String,
    pub kind: RustCargoCommandKind,
    pub arguments: Vec<String>,
    pub runner_arguments: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RustCargoCommandKind {
    CargoTest,
    NextestRun,
}

impl CargoTestInvocation {
    /// Where `test` (or `nextest run`) sits in the arguments. Only
    /// `cargo_invocation` builds an invocation, and it refuses a command
    /// without one.
    pub(crate) fn command_position(&self) -> usize {
        match self.kind {
            RustCargoCommandKind::CargoTest => self
                .arguments
                .iter()
                .position(|argument| argument == "test"),
            RustCargoCommandKind::NextestRun => self
                .arguments
                .windows(2)
                .position(|pair| pair == ["nextest", "run"]),
        }
        .expect("cargo_invocation keeps the test subcommand")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RustLibtestSelection {
    pub list_arguments: Vec<String>,
    test_threads: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RustCargoExecutionSelection {
    pub run_libtests: bool,
    pub run_doctests: bool,
    /// The command asked for every test, not `--doc` by name: Cargo then
    /// runs doctests only for the selected packages that can have them.
    pub implicit_doctests: bool,
    pub doctest_arguments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NextestListInvocation {
    pub arguments: Vec<String>,
    /// The run consumes these once its build options have been applied
    /// by the listing. None keeps the original build and platform settings.
    pub reuse_options: Option<Vec<String>>,
    /// Resolve packages with the toolchain and Cargo settings used by list.
    pub metadata_arguments: Vec<String>,
    pub runner_arguments: Vec<String>,
}

pub(crate) fn nextest_version_arguments(invocation: &CargoTestInvocation) -> Vec<String> {
    let command = invocation.command_position();
    let mut arguments = invocation.arguments[..command].to_vec();
    arguments.extend(["nextest".into(), "--version".into()]);
    arguments
}

fn nextest_run_only_option(argument: &str) -> Option<bool> {
    let name = argument.split_once('=').map_or(argument, |(name, _)| name);
    match name {
        "-j"
        | "--jobs"
        | "--test-threads"
        | "--retries"
        | "--flaky-result"
        | "--max-fail"
        | "--no-tests"
        | "--failure-output"
        | "--success-output"
        | "--status-level"
        | "--final-status-level"
        | "--show-progress"
        | "--max-progress-running"
        | "--message-format"
        | "--message-format-version" => Some(!argument.contains('=')),
        "--fail-fast"
        | "--ff"
        | "--no-fail-fast"
        | "--nff"
        | "--no-capture"
        | "--nocapture"
        | "--no-output-indent"
        | "--hide-progress-bar"
        | "--no-input-handler" => Some(false),
        // `-j` alone, or with `=`, is matched above: what reaches here is `-j4`.
        _ if argument.starts_with("-j") => Some(false),
        _ => None,
    }
}

fn nextest_unsupported_run_option(argument: &str) -> Option<bool> {
    let name = argument.split_once('=').map_or(argument, |(name, _)| name);
    match name {
        "-R"
        | "--rerun"
        | "--debugger"
        | "--tracer"
        | "--stress-count"
        | "--stress-duration"
        | "--archive-file"
        | "--archive-format"
        | "--extract-to"
        | "--cargo-metadata"
        | "--workspace-remap"
        | "--binaries-metadata"
        | "--target-dir-remap"
        | "--build-dir-remap" => Some(!argument.contains('=')),
        "--no-run" | "--extract-overwrite" | "--persist-extract-tempdir" => Some(false),
        _ => None,
    }
}

/// A list builds the binaries. A run reusing them must omit Cargo build
/// arguments, but still needs every nextest filter and configuration option.
/// Options that change the metadata source or platform require the original
/// run command so nextest resolves that configuration itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NextestOption {
    Build,
    Both,
    Resolve,
    Run,
}

fn nextest_shared_option(argument: &str) -> Option<(NextestOption, bool)> {
    use NextestOption::*;
    let name = argument.split_once('=').map_or(argument, |(name, _)| name);
    let separate = !argument.contains('=');
    match name {
        "-p"
        | "--package"
        | "--exclude"
        | "--bin"
        | "--example"
        | "--test"
        | "--bench"
        | "-F"
        | "--features"
        | "--build-jobs"
        | "--cargo-profile"
        | "--cargo-message-format" => Some((Build, separate)),
        "--workspace"
        | "--all"
        | "--lib"
        | "--bins"
        | "--examples"
        | "--tests"
        | "--benches"
        | "--all-targets"
        | "--all-features"
        | "--no-default-features"
        | "-r"
        | "--release"
        | "--frozen"
        | "--locked"
        | "--offline"
        | "--cargo-quiet"
        | "--cargo-verbose"
        | "--future-incompat-report" => Some((Build, false)),
        "--target" | "--target-dir" | "-Z" | "--manifest-path" => Some((Resolve, separate)),
        "--timings" | "--unit-graph" | "--ignore-rust-version" => Some((Resolve, false)),
        "--color" | "--config" | "--run-ignored" | "--partition" | "--platform-filter" | "-E"
        | "--filterset" | "--filter-expr" | "--config-file" | "--user-config-file"
        | "--tool-config-file" | "-P" | "--profile" => Some((Both, separate)),
        "--no-pager"
        | "-v"
        | "--verbose"
        | "--ignore-default-filter"
        | "--override-version-check" => Some((Both, false)),
        // With a value attached, the next argument belongs to another option.
        _ if name.starts_with("-p") || name.starts_with("-F") => Some((Build, false)),
        _ if name.starts_with("-E") || name.starts_with("-P") => Some((Both, false)),
        _ if name.starts_with("-Z") => Some((Resolve, false)),
        _ if argument.len() > 2
            && argument.starts_with('-')
            && argument[1..].bytes().all(|byte| byte == b'v') =>
        {
            Some((Both, false))
        }
        _ => None,
    }
}

/// Keep test names and nextest filters out of the build key. Walk whole
/// options so a value that looks like a test name stays with its flag.
/// Leave opaque wrappers and unrecognized options keyed on the full command.
pub(crate) fn rust_build_command(command: &[String]) -> Option<String> {
    if executable_name(command.first()?) != "cargo" {
        return None;
    }
    let start = 1 + usize::from(command.get(1)?.starts_with('+'));
    let nextest = command
        .get(start..start + 2)
        .is_some_and(|pair| pair == ["nextest", "run"]);
    let end = if nextest {
        start + 2
    } else if command.get(start)? == "test" {
        start + 1
    } else {
        return None;
    };
    let mut filtered = false;
    let mut build = command[..end].to_vec();
    let mut args = &command[end..];
    while let Some(argument) = args.first() {
        if !argument.starts_with('-') {
            // Cargo rejects a second TESTNAME. A cache hit must not bypass that check.
            if filtered && !nextest {
                return None;
            }
            filtered = true;
            args = &args[1..];
            continue;
        }
        let takes_value = if nextest {
            nextest_run_only_option(argument)
                .or_else(|| nextest_shared_option(argument).map(|(_, separate)| separate))?
        } else {
            // A short option combined with -vv might consume the next word.
            if argument.starts_with("-vv") && !argument[1..].bytes().all(|b| b == b'v') {
                return None;
            }
            cargo_option_takes_value(argument)?
        };
        let (words, tail) = args.split_at_checked(1 + usize::from(takes_value))?;
        let name = argument.split('=').next().unwrap();
        if !matches!(name, "--partition" | "--filterset" | "--filter-expr")
            && !name.starts_with("-E")
        {
            build.extend_from_slice(words);
        }
        args = tail;
    }
    Some(build.join("\0"))
}

/// Reprojects a pinned `nextest run` invocation into the stable machine-readable
/// `nextest list` contract. Selection/build/configuration arguments are kept
/// byte-for-byte. Runner and presentation arguments are removed because they
/// do not affect the selected-test catalog. Options whose selection semantics
/// require an external recording or a different execution mode fail closed.
pub(crate) fn nextest_list_invocation(
    invocation: &CargoTestInvocation,
) -> Result<NextestListInvocation, RustTestRunnerError> {
    let command = invocation.command_position();
    let mut arguments = invocation.arguments[..command].to_vec();
    arguments.extend(["nextest".into(), "list".into()]);
    let mut metadata_arguments = arguments[..command]
        .iter()
        .filter(|argument| argument.starts_with('+'))
        .cloned()
        .collect::<Vec<_>>();
    metadata_arguments.extend(["metadata".into(), "--format-version=1".into()]);
    let mut reuse_options = Some(Vec::new());
    let mut index = command + 2;
    while index < invocation.arguments.len() {
        let argument = &invocation.arguments[index];
        let start = index;
        if argument == "--" {
            reuse_options = None;
            arguments.extend(invocation.arguments[index..].iter().cloned());
            break;
        }
        if let Some(takes_value) = nextest_unsupported_run_option(argument) {
            if takes_value && invocation.arguments.get(index + 1).is_none() {
                return Err(RustTestRunnerError::UnsupportedCommand(format!(
                    "nextest option {argument} has no value"
                )));
            }
            return Err(RustTestRunnerError::UnsupportedCommand(format!(
                "nextest option {argument} cannot yet be assigned exact selected-test identity"
            )));
        }
        let (kind, takes_value) = if let Some(value) = nextest_run_only_option(argument) {
            (NextestOption::Run, value)
        } else if let Some(option) = nextest_shared_option(argument) {
            option
        } else if argument.starts_with('-') {
            return Err(RustTestRunnerError::UnsupportedCommand(format!(
                "the pinned nextest run contract does not recognize option {argument}"
            )));
        } else {
            (NextestOption::Both, false)
        };
        if takes_value {
            index += 1;
            if index == invocation.arguments.len() {
                return Err(RustTestRunnerError::UnsupportedCommand(format!(
                    "nextest option {argument} has no value"
                )));
            }
        }
        let words = &invocation.arguments[start..=index];
        // Project whole options here so that a value looking like a flag
        // never becomes a Cargo setting.
        let name = argument
            .split_once('=')
            .map_or(argument.as_str(), |(name, _)| name);
        match name {
            "--manifest-path"
            | "--config"
            | "--locked"
            | "--frozen"
            | "--offline"
            | "--ignore-rust-version" => metadata_arguments.extend_from_slice(words),
            _ if name.starts_with("-Z") => metadata_arguments.extend_from_slice(words),
            _ => {}
        }
        if kind != NextestOption::Run {
            arguments.extend_from_slice(words);
        }
        match kind {
            NextestOption::Resolve => reuse_options = None,
            NextestOption::Build => {}
            NextestOption::Both | NextestOption::Run => {
                if let Some(options) = &mut reuse_options {
                    options.extend_from_slice(words);
                }
            }
        }
        index += 1;
    }
    arguments.extend(["--message-format".into(), "json".into()]);
    Ok(NextestListInvocation {
        arguments,
        reuse_options,
        metadata_arguments,
        runner_arguments: invocation.runner_arguments.clone(),
    })
}

pub(crate) fn cargo_invocation(
    root: &Path,
    command: &[String],
) -> Result<CargoTestInvocation, RustTestRunnerError> {
    // A process argv is already tokenized. Joining and shell-parsing a direct
    // Cargo command destroys quotes that are payload (not shell syntax), most
    // notably TOML strings passed to Cargo's --config. Only opaque wrapper or
    // package-script commands need textual expansion and shell tokenization.
    let words = if command.iter().any(|word| executable_name(word) == "cargo") {
        command.to_vec()
    } else {
        // A package script runs with the arguments after its name appended,
        // so a filter given to `npm test -- adds` reaches Cargo.
        let expanded = crate::project_discovery::script_command(root, command)
            .unwrap_or_else(|| crate::project_discovery::expanded_command(root, command));
        shell_words(&expanded)?
    };
    let cargo = words
        .iter()
        .position(|word| executable_name(word) == "cargo")
        .ok_or_else(|| RustTestRunnerError::UnsupportedCommand(
            "Rust was detected, but the expanded command does not expose a stable Cargo invocation".into(),
        ))?;
    let cargo_test = words[cargo + 1..]
        .iter()
        .position(|word| word == "test")
        .map(|position| cargo + 1 + position);
    let nextest = words[cargo + 1..]
        .windows(2)
        .position(|pair| pair == ["nextest", "run"])
        .map(|position| cargo + 1 + position);
    let (kind, command) = match (cargo_test, nextest) {
        (Some(test), None) => (RustCargoCommandKind::CargoTest, test),
        (None, Some(nextest)) => (RustCargoCommandKind::NextestRun, nextest),
        (Some(_), Some(_)) => {
            return Err(RustTestRunnerError::UnsupportedCommand(
                "the Cargo invocation ambiguously contains both test and nextest run".into(),
            ));
        }
        (None, None) => {
            return Err(RustTestRunnerError::UnsupportedCommand(
                "the owned Rust runner currently requires `cargo test` or `cargo nextest run`; cross remains explicitly unsupported"
                    .into(),
            ));
        }
    };
    if words[cargo + 1..command]
        .iter()
        .any(|word| matches!(word.as_str(), "&&" | "||" | ";" | "|"))
    {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "the Cargo invocation contains a shell boundary before `test`".into(),
        ));
    }
    let command_end = command
        + if kind == RustCargoCommandKind::NextestRun {
            1
        } else {
            0
        };
    let mut arguments = words[cargo + 1..=command_end].to_vec();
    let mut runner_arguments = Vec::new();
    let mut after_separator = false;
    for argument in &words[command_end + 1..] {
        if argument == "--" && !after_separator {
            after_separator = true;
            continue;
        }
        if matches!(argument.as_str(), "&&" | "||" | ";" | "|") {
            return Err(RustTestRunnerError::UnsupportedCommand(
                "the Cargo test command contains an unsupported shell boundary".into(),
            ));
        }
        if after_separator {
            runner_arguments.push(argument.clone());
        } else {
            arguments.push(argument.clone());
        }
    }
    Ok(CargoTestInvocation {
        program: words[cargo].clone(),
        kind,
        arguments,
        runner_arguments,
    })
}

fn cargo_option_takes_value(argument: &str) -> Option<bool> {
    let name = argument.split_once('=').map_or(argument, |(name, _)| name);
    match name {
        "-p" | "--package" | "--exclude" | "--bin" | "--example" | "--test" | "--bench" | "-F"
        | "--features" | "-j" | "--jobs" | "--profile" | "--target" | "--target-dir"
        | "--message-format" | "--color" | "--config" | "-Z" | "--manifest-path" => {
            Some(!argument.contains('='))
        }
        "--no-run"
        | "--no-fail-fast"
        | "--future-incompat-report"
        | "-q"
        | "--quiet"
        | "-v"
        | "--verbose"
        | "--workspace"
        | "--all"
        | "--lib"
        | "--bins"
        | "--examples"
        | "--tests"
        | "--benches"
        | "--all-targets"
        | "--doc"
        | "--all-features"
        | "--no-default-features"
        | "-r"
        | "--release"
        | "--timings"
        | "--ignore-rust-version"
        | "--locked"
        | "--offline"
        | "--frozen" => Some(false),
        _ if argument.starts_with("-vv") => Some(false),
        // `-p`, `-F` and `-j` alone, or with `=`, are matched above.
        _ if ["-p", "-F", "-j"]
            .iter()
            .any(|short| argument.starts_with(short)) =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn test_filter(invocation: &CargoTestInvocation) -> Option<String> {
    // `rust_cargo_execution_selection` has already refused an option Cargo's
    // contract does not know and an option missing its value.
    let mut cargo_filter = None;
    let mut index = invocation.command_position() + 1;
    while index < invocation.arguments.len() {
        let argument = &invocation.arguments[index];
        if argument.starts_with('-') {
            if cargo_option_takes_value(argument) == Some(true) {
                index += 1;
            }
        } else {
            // The build has run by now, and Cargo refuses a second TESTNAME.
            cargo_filter = Some(argument.clone());
        }
        index += 1;
    }

    cargo_filter
}

/// A custom test program gets the positional test name, then the words
/// after Cargo's separator, including options that are its own.
pub(crate) fn custom_arguments(invocation: &CargoTestInvocation) -> Vec<String> {
    test_filter(invocation)
        .into_iter()
        .chain(invocation.runner_arguments.iter().cloned())
        .collect()
}

pub(crate) fn rust_libtest_selection(
    invocation: &CargoTestInvocation,
) -> Result<RustLibtestSelection, RustTestRunnerError> {
    let mut list_arguments = test_filter(invocation).into_iter().collect::<Vec<_>>();
    let mut test_threads = None;
    let mut index = 0;
    while index < invocation.runner_arguments.len() {
        let argument = &invocation.runner_arguments[index];
        match argument.as_str() {
            "--ignored" | "--include-ignored" | "--exclude-should-panic" | "--test" | "--bench" => {
                list_arguments.push(argument.clone());
            }
            "--exact" => list_arguments.push(argument.clone()),
            "--skip" => {
                let value = invocation.runner_arguments.get(index + 1).ok_or_else(|| {
                    RustTestRunnerError::UnsupportedCommand(
                        "libtest --skip has no filter value".into(),
                    )
                })?;
                list_arguments.extend([argument.clone(), value.clone()]);
                index += 1;
            }
            _ if argument.starts_with("--skip=") && argument.len() > "--skip=".len() => {
                list_arguments.push(argument.clone());
            }
            "--test-threads" => {
                let value = invocation.runner_arguments.get(index + 1).ok_or_else(|| {
                    RustTestRunnerError::UnsupportedCommand(
                        "libtest --test-threads has no value".into(),
                    )
                })?;
                let parsed = parse_libtest_threads(value)?;
                if test_threads.replace(parsed).is_some() {
                    return Err(RustTestRunnerError::UnsupportedCommand(
                        "libtest --test-threads was provided more than once".into(),
                    ));
                }
                index += 1;
            }
            _ if argument.starts_with("--test-threads=") => {
                let value = &argument["--test-threads=".len()..];
                let parsed = parse_libtest_threads(value)?;
                if test_threads.replace(parsed).is_some() {
                    return Err(RustTestRunnerError::UnsupportedCommand(
                        "libtest --test-threads was provided more than once".into(),
                    ));
                }
            }
            "-Z" => {
                let value = invocation.runner_arguments.get(index + 1).ok_or_else(|| {
                    RustTestRunnerError::UnsupportedCommand(
                        "libtest -Z has no feature value".into(),
                    )
                })?;
                // `exclude-should-panic` and the other unstable selection
                // flags must be parsed under the same libtest feature gate
                // during discovery. The user's exact pair is also preserved
                // unchanged for the real artifact execution.
                list_arguments.extend([argument.clone(), value.clone()]);
                index += 1;
            }
            // `-Z` alone is matched above.
            _ if argument.starts_with("-Z") => {
                list_arguments.push(argument.clone());
            }
            "--logfile" | "--color" | "--format" | "--shuffle-seed" => {
                if invocation.runner_arguments.get(index + 1).is_none() {
                    return Err(RustTestRunnerError::UnsupportedCommand(format!(
                        "libtest {argument} has no value"
                    )));
                }
                // Presentation-only values must not leak into the synthetic
                // terse listing. The original argument and value are passed
                // byte-for-byte to the one stock artifact execution.
                index += 1;
            }
            _ if ["--logfile=", "--color=", "--format=", "--shuffle-seed="]
                .iter()
                .any(|prefix| argument.starts_with(prefix) && argument.len() > prefix.len()) => {}
            "--force-run-in-process"
            | "--fail-fast"
            | "--no-capture"
            | "--nocapture"
            | "-q"
            | "--quiet"
            | "--show-output"
            | "--report-time"
            | "--ensure-time"
            | "--shuffle" => {
                // These affect only scheduling, execution or presentation.
                // They are intentionally absent from discovery and retained
                // unchanged in the real artifact argv.
            }
            "--list" | "-h" | "--help" => {
                return Err(RustTestRunnerError::UnsupportedCommand(format!(
                    "libtest {argument} does not execute a test suite; exact non-execution mode support is not implemented"
                )));
            }
            _ if !argument.starts_with('-') => list_arguments.push(argument.clone()),
            _ => {
                return Err(RustTestRunnerError::UnsupportedCommand(format!(
                    "the pinned Rust 1.95 libtest discovery contract does not recognize option {argument}"
                )));
            }
        }
        index += 1;
    }
    Ok(RustLibtestSelection {
        list_arguments,
        test_threads,
    })
}

fn test_scratch_directory(command: &mut Command) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.prefix("sc-").tempdir()?;
    #[cfg(windows)]
    command.env("TMP", dir.path()).env("TEMP", dir.path());
    #[cfg(not(windows))]
    command.env("TMPDIR", dir.path());
    Ok(dir)
}

/// Independent native test processes and standalone doctest workers
/// share the same libtest limit, with a command-line override first.
pub(crate) fn libtest_parallelism(requested: Option<usize>) -> usize {
    requested
        .or_else(|| {
            std::env::var("RUST_TEST_THREADS")
                .ok()?
                .parse::<std::num::NonZeroUsize>()
                .ok()
                .map(usize::from)
        })
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from))
}

fn parse_libtest_threads(value: &str) -> Result<usize, RustTestRunnerError> {
    match value.parse::<usize>() {
        Ok(0) => Err(RustTestRunnerError::UnsupportedCommand(
            "argument for --test-threads must not be 0".into(),
        )),
        Ok(value) => Ok(value),
        Err(error) => Err(RustTestRunnerError::UnsupportedCommand(format!(
            "argument for --test-threads must be a number > 0 (error: {error})"
        ))),
    }
}

pub(crate) fn rust_cargo_execution_selection(
    invocation: &CargoTestInvocation,
) -> Result<RustCargoExecutionSelection, RustTestRunnerError> {
    if invocation.kind == RustCargoCommandKind::NextestRun {
        return Ok(RustCargoExecutionSelection {
            run_libtests: true,
            run_doctests: false,
            implicit_doctests: false,
            doctest_arguments: Vec::new(),
        });
    }
    let test = invocation.command_position();
    let mut doc = false;
    let mut other_target = false;
    let mut index = test + 1;
    while index < invocation.arguments.len() {
        let argument = &invocation.arguments[index];
        let name = argument
            .split_once('=')
            .map_or(argument.as_str(), |(name, _)| name);
        match name {
            "--doc" => doc = true,
            "--lib" | "--bins" | "--bin" | "--examples" | "--example" | "--tests" | "--test"
            | "--benches" | "--bench" | "--all-targets" => other_target = true,
            _ => {}
        }
        if argument.starts_with('-') {
            let takes_value = cargo_option_takes_value(argument).ok_or_else(|| {
                RustTestRunnerError::UnsupportedCommand(format!(
                    "the pinned Cargo test contract does not recognize option {argument}"
                ))
            })?;
            if takes_value {
                index += 1;
                if index == invocation.arguments.len() {
                    return Err(RustTestRunnerError::UnsupportedCommand(format!(
                        "Cargo option {argument} has no value"
                    )));
                }
            }
        }
        index += 1;
    }
    if doc && other_target {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "Cargo --doc cannot be combined with another explicit target selection".into(),
        ));
    }
    let run_doctests = doc || !other_target;
    let run_libtests = !doc;
    let mut doctest_arguments = invocation.arguments.clone();
    if run_doctests && !doc {
        doctest_arguments.insert(test + 1, "--doc".into());
    }
    if !invocation.runner_arguments.is_empty() {
        doctest_arguments.push("--".into());
        doctest_arguments.extend(invocation.runner_arguments.iter().cloned());
    }
    Ok(RustCargoExecutionSelection {
        run_libtests,
        run_doctests,
        implicit_doctests: run_doctests && !doc,
        doctest_arguments,
    })
}

pub(crate) fn relative_source(root: &Path, path: &Path) -> Result<String, RustTestRunnerError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| RustTestRunnerError::UnsafeArtifact(path.display().to_string()))?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(RustTestRunnerError::UnsafeArtifact(
            path.display().to_string(),
        ));
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// The build step decides three things for itself: it builds without running,
/// reads Cargo's JSON, and builds into Supercov's own target directory. The
/// command's own `--message-format` and `--target-dir` would collide with
/// those, so they are left out of the build; `--no-run` asks for no test at
/// all, which leaves nothing to measure.
fn build_owned_arguments(arguments: Vec<String>) -> Result<Vec<String>, RustTestRunnerError> {
    let mut kept = Vec::with_capacity(arguments.len());
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let name = argument
            .split_once('=')
            .map_or(argument.as_str(), |(name, _)| name);
        match name {
            "--no-run" => {
                return Err(RustTestRunnerError::UnsupportedCommand(
                    "`--no-run` builds the tests without running any, so there is nothing to measure; give it to Supercov's own command, `supercov -- cargo test … --no-run`, to build once for runs that reuse the build".into(),
                ));
            }
            "--message-format" | "--target-dir" => {
                if !argument.contains('=') {
                    arguments.next();
                }
            }
            _ => kept.push(argument),
        }
    }
    Ok(kept)
}

fn target_manifest(path: &Path) -> Result<toml::Table, RustTestRunnerError> {
    // fault-site: rust-test-runner.harness-manifest
    let text = fs::read_to_string(path).map_err(io_error)?;
    text.parse()
        .map_err(|error| RustTestRunnerError::CargoJson(format!("{}: {error}", path.display())))
}

/// Cargo's compiler-artifact message gives us the manifest and target,
/// but leaves out the harness setting. An implicit target uses libtest.
fn custom_harness(manifest: &toml::Table, kind: &str, name: &str) -> bool {
    let section = match kind {
        "test" | "bench" | "bin" | "example" => kind,
        _ => "lib",
    };
    let target = manifest.get(section).and_then(|entry| {
        if section == "lib" {
            return Some(entry);
        }
        entry
            .as_array()?
            .iter()
            .find(|table| table.get("name").and_then(toml::Value::as_str) == Some(name))
    });
    target
        .and_then(|table| table.get("harness"))
        .and_then(toml::Value::as_bool)
        == Some(false)
}

fn build_test_artifacts(
    project: &PreparedRustProject,
    lint_invocation: &CargoTestInvocation,
) -> Result<BuiltTests, RustTestRunnerError> {
    let mut invocation = lint_invocation.clone();
    invocation.arguments = build_owned_arguments(invocation.arguments)?;
    invocation
        .arguments
        .extend(["--no-run".into(), "--message-format=json".into()]);
    // The instrumented workspace is ephemeral and its sources are generated,
    // so the HOST crate's lint policy must not reject them: serde builds with
    // `#![deny(warnings)]`, and http's `if ({ frame ... })` decision wrapping
    // trips `unused_parens` into a hard error under it. Capping lints to warn
    // changes nothing about the user's own `cargo test` runs. The user's
    // RUSTFLAGS are preserved ahead of the cap.
    let output = Command::new(&invocation.program)
        .args(invocation.arguments)
        .current_dir(&project.workspace_root)
        .env("CARGO_TARGET_DIR", &project.target_directory)
        .envs(build_environment(project, lint_invocation))
        // fault-site: rust-test-runner.build-test-artifacts
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    if !output.status.success() {
        // With --message-format=json the compiler's diagnostics travel on
        // stdout as JSON and Cargo's own summary on stderr; show both, or a
        // failed build says only which crate failed.
        let rendered = output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
            .filter(|message| {
                message["reason"] == "compiler-message" && message["message"]["level"] == "error"
            })
            .filter_map(|message| message["message"]["rendered"].as_str().map(str::to_owned))
            .collect::<String>();
        return Err(RustTestRunnerError::CargoFailed(format!(
            "{rendered}{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let canonical_target = fs::canonicalize(&project.target_directory)
        .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    let mut artifacts = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut fresh = true;
    // Cargo ends its messages with `build-finished`, so there is a line.
    output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .try_for_each(|line| -> Result<(), RustTestRunnerError> {
            let message: CargoMessage = serde_json::from_slice(line)
                .map_err(|error| RustTestRunnerError::CargoJson(error.to_string()))?;
            fresh &= message.fresh || message.reason != "compiler-artifact";
            if message.reason != "compiler-artifact"
                || !message.profile.as_ref().is_some_and(|profile| profile.test)
            {
                return Ok(());
            }
            let (Some(executable), Some(target)) = (message.executable, message.target) else {
                return Ok(());
            };
            let executable = fs::canonicalize(&executable)
                .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
            if !executable.starts_with(&canonical_target)
                || !fs::metadata(&executable).is_ok_and(|metadata| metadata.is_file())
            {
                return Err(RustTestRunnerError::UnsafeArtifact(
                    executable.display().to_string(),
                ));
            }
            let source = fs::canonicalize(target.src_path)
                .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
            let source = relative_source(&project.workspace_root, &source)?;
            let package_directory = message
                .manifest_path
                .as_deref()
                .and_then(Path::parent)
                .unwrap_or(&project.workspace_root)
                .to_path_buf();
            let manifest = match manifests.entry(package_directory.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(target_manifest(&package_directory.join("Cargo.toml"))?)
                }
            };
            let custom = custom_harness(
                manifest,
                target.kind.first().map_or("", String::as_str),
                &target.name,
            );
            artifacts.push(TestArtifact {
                custom,
                executable,
                package_directory,
                name: target.name,
                kind: if target.kind.iter().any(|kind| kind == "test") {
                    "integration".into()
                } else {
                    "unit".into()
                },
                source,
            });
            Ok(())
        })?;
    artifacts.sort_by(|left, right| left.executable.cmp(&right.executable));
    artifacts.dedup_by(|left, right| left.executable == right.executable);
    if artifacts.is_empty() {
        return Err(RustTestRunnerError::CargoJson(
            "Cargo emitted no libtest artifacts".into(),
        ));
    }
    Ok(BuiltTests { artifacts, fresh })
}

/// The test binaries Cargo named, and whether it built nothing to do so.
struct BuiltTests {
    artifacts: Vec<TestArtifact>,
    fresh: bool,
}

/// In the copy: the binaries a run found built, for the next one to start its
/// tests from while Cargo is still looking whether they are.
const BUILT_TESTS: &str = ".supercov/rust-built-tests.json";

/// What `BUILT_TESTS` holds. It is written only once Cargo has built nothing
/// for the copy as it is: a project Cargo builds something of each time never
/// has its tests started early.
#[derive(Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
struct RememberedTests {
    target_libdir: PathBuf,
    artifacts: Vec<TestArtifact>,
}

impl RememberedTests {
    fn read(project: &PreparedRustProject) -> Option<Self> {
        let text = fs::read(project.workspace_root.join(BUILT_TESTS)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    /// Remembers this build when `fresh`, and forgets any other.
    fn keep(&self, project: &PreparedRustProject, fresh: bool) {
        let path = project.workspace_root.join(BUILT_TESTS);
        if fresh {
            let text = serde_json::to_vec(self).expect("plain data serializes");
            let _ = fs::write(path, text);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

/// How a test artifact runs: as itself, or through the runner Cargo would
/// run it with (`target.<triple>.runner`) -- `wasm-bindgen-test-runner` for a
/// wasm32 module, an emulator for another architecture. Running it any other
/// way runs something Cargo would not.
#[derive(Debug, Clone, Default)]
pub(crate) struct ArtifactLauncher {
    runner: Option<crate::rust_cargo_configuration::RustCargoResolvedRunner>,
    /// Variables the runner reads, from what started the tests: the browser
    /// driver `wasm-pack test` chose, headless or not.
    environment: Vec<(String, String)>,
    /// The proxy each browser test's runner drives Chrome through, which
    /// takes the page's regions before the runner closes its session.
    browser: Option<std::sync::Arc<crate::rust_wasm_browser::BrowserReader>>,
    /// A browser whose tests run unmeasured, to say so.
    unmeasured_browser: Option<String>,
    /// The instrumentation's token, which a page's regions must carry.
    token: String,
    /// The runner is `wasm-bindgen-test-runner`.
    wasm_bindgen_runner: bool,
    /// `NODE_OPTIONS` for a wasm module the runner runs under Node: a hook
    /// that writes each crate's region, which lives in the module's memory,
    /// to the test's evidence directory as the process ends.
    node_options: Option<OsString>,
}

impl ArtifactLauncher {
    /// The launcher for the one target this invocation builds for.
    pub(crate) fn for_invocation(
        project: &PreparedRustProject,
        invocation: &CargoTestInvocation,
        hook_directory: &Path,
    ) -> Result<Self, RustTestRunnerError> {
        Self::for_invocation_with(
            project,
            invocation,
            hook_directory,
            std::env::var_os("NODE_OPTIONS"),
        )
    }

    /// `for_invocation`, with the user's own `NODE_OPTIONS`.
    fn for_invocation_with(
        project: &PreparedRustProject,
        invocation: &CargoTestInvocation,
        hook_directory: &Path,
        user_node_options: Option<OsString>,
    ) -> Result<Self, RustTestRunnerError> {
        // A runner configuration Supercov cannot read is refused, as nextest's
        // is: run without it, tests Cargo would run through a runner would
        // run as native binaries and pass where `cargo test` fails.
        let plan = crate::rust_cargo_configuration::resolve_cargo_runner_plan(
            &project.workspace_root,
            &project.workspace_root,
            invocation,
        )
        .map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
        let [target] = plan.targets.as_slice() else {
            if plan
                .targets
                .iter()
                .any(|target| target.underlying_runner.is_some())
            {
                return Err(RustTestRunnerError::UnsupportedCommand(
                    "a command that builds for several targets, one of them with a target runner, cannot be run test by test".into(),
                ));
            }
            return Ok(Self::default());
        };
        let Some(runner) = &target.underlying_runner else {
            return Ok(Self::default());
        };
        let node_options = if target.target.starts_with("wasm32-") {
            // fault-site: rust-test-runner.for-invocation-with.create-dir-all
            fs::create_dir_all(hook_directory).map_err(io_error)?;
            let hook = hook_directory.join("rust-wasm-node.mjs");
            // fault-site: rust-test-runner.for-invocation-with.write
            fs::write(&hook, RUST_WASM_NODE_HOOK).map_err(io_error)?;
            let mut options = user_node_options.unwrap_or_default();
            if !options.is_empty() {
                options.push(" ");
            }
            options.push(format!("--import={}", file_url(&hook)));
            Some(options)
        } else {
            None
        };
        let runner = runner.resolve(&project.workspace_root);
        let wasm_bindgen_runner = Path::new(&runner.program)
            .file_stem()
            .is_some_and(|name| name == "wasm-bindgen-test-runner");
        Ok(Self {
            runner: Some(runner),
            environment: Vec::new(),
            browser: None,
            unmeasured_browser: None,
            token: project.probes.token.clone(),
            wasm_bindgen_runner,
            node_options,
        })
    }

    /// The runner's variables; and, for tests `wasm-bindgen-test-runner`
    /// runs in Chrome, the reader of their pages.
    pub(crate) fn with_environment(self, environment: &[(String, String)]) -> Self {
        self.with_environment_from(environment, &|name| std::env::var_os(name))
    }

    /// `with_environment`, with `ambient` as the process's own variables.
    fn with_environment_from(
        mut self,
        environment: &[(String, String)],
        ambient: &dyn Fn(&str) -> Option<OsString>,
    ) -> Self {
        self.environment = environment.to_vec();
        let in_node = environment
            .iter()
            .any(|(name, _)| name == "WASM_BINDGEN_TEST_ONLY_NODE")
            || ambient("WASM_BINDGEN_TEST_ONLY_NODE").is_some();
        if !self.wasm_bindgen_runner || in_node {
            return self;
        }
        match crate::rust_wasm_browser::browser_from(environment, ambient) {
            Some(crate::rust_wasm_browser::Browser::Chrome(driver, arguments)) => {
                match crate::rust_wasm_browser::BrowserReader::start(
                    &driver,
                    &arguments,
                    &self.token,
                ) {
                    Ok(reader) => self.browser = Some(std::sync::Arc::new(reader)),
                    Err(error) => self.unmeasured_browser = Some(format!("Chrome ({error})")),
                }
            }
            Some(crate::rust_wasm_browser::Browser::Other(name)) => {
                // Said only where the driver was chosen by name: a driver
                // found on PATH may never be used (the tests may run in Node).
                // A remote driver, Chrome's included, is always named.
                let named = [
                    "GECKODRIVER",
                    "SAFARIDRIVER",
                    "MSEDGEDRIVER",
                    "GECKODRIVER_REMOTE",
                    "SAFARIDRIVER_REMOTE",
                    "CHROMEDRIVER_REMOTE",
                    "MSEDGEDRIVER_REMOTE",
                ]
                .iter()
                .any(|variable| {
                    environment.iter().any(|(key, _)| key == variable)
                        || ambient(variable).is_some()
                });
                if named {
                    self.unmeasured_browser = Some(name);
                }
            }
            None => {}
        }
        self
    }

    /// The browser whose tests this run cannot read, if one was named.
    pub(crate) fn unmeasured_browser(&self) -> Option<&str> {
        self.unmeasured_browser.as_deref()
    }

    /// The command that runs `executable`, writing its evidence to
    /// `evidence` when it is a test run.
    pub(crate) fn command(&self, executable: &Path, evidence: Option<&Path>) -> Command {
        let mut command = match &self.runner {
            Some(runner) => {
                let mut command = Command::new(&runner.program);
                command.args(&runner.arguments);
                // A WASI runtime gives the module neither the host's
                // directories nor its environment: the evidence directory,
                // and the variable naming it, are handed over by name.
                if let Some(evidence) = evidence
                    && is_wasi_runtime(&runner.program)
                {
                    command
                        .arg(format!("--dir={}", evidence.display()))
                        .arg(format!(
                            "--env=SUPERCOV_RUST_EVIDENCE_DIR={}",
                            evidence.display()
                        ));
                }
                command.arg(executable);
                command
            }
            None => Command::new(executable),
        };
        if let Some(options) = &self.node_options {
            command.env("NODE_OPTIONS", options);
        }
        command.envs(self.environment.iter().map(|(name, value)| (name, value)));
        if let (Some(browser), Some(evidence)) = (&self.browser, evidence) {
            command.env("CHROMEDRIVER_REMOTE", browser.remote_url(evidence));
        }
        command
    }
}

/// Whether a runner program is a WASI runtime, by its name: wasmtime and
/// wasmer both take `--dir` and `--env` before the module.
fn is_wasi_runtime(program: &Path) -> bool {
    program
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "wasmtime" | "wasmer"))
}

const RUST_WASM_NODE_HOOK: &str = include_str!("../runtime-assets/rust-wasm-node.mjs");

/// A `file:` URL for a path, as `node --import` takes it: bytes outside the
/// unreserved set are percent-encoded, so a space or a `#` is the path's.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    let text = path.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        url.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// The tests an artifact would run for this invocation. `filters` are the
/// user's libtest arguments that select tests -- a name, `--skip`, `--exact`,
/// `--ignored` -- and libtest applies them to `--list` exactly as it applies
/// them to a run, so the enumeration is the set plain Cargo would execute.
fn list_tests(
    launcher: &ArtifactLauncher,
    executable: &Path,
    filters: &[String],
    environment: &[(&'static str, OsString)],
) -> Result<Vec<String>, RustTestRunnerError> {
    let output = launcher
        .command(executable, None)
        .args(["--list", "--format", "terse"])
        .args(filters)
        .envs(environment.iter().map(|(key, value)| (key, value)))
        // fault-site: rust-test-runner.list-tests
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    if !output.status.success() {
        // A libtest binary that dies on a signal writes nothing to stderr, so
        // reporting stderr alone produces an empty, undiagnosable message.
        // Name the artifact and how it ended, and fall back to stdout.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            format!("no stderr; stdout was {stdout}")
        } else {
            "no output on either stream".to_owned()
        };
        return Err(RustTestRunnerError::ListFailed(format!(
            "{} exited with {} when asked to --list: {detail}",
            executable.display(),
            output.status
        )));
    }
    let mut tests = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    tests.sort();
    tests.dedup();
    Ok(tests)
}

/// What one test process recorded: the coverage snapshot and the assertion
/// phases the evidence witnesses.
pub(crate) struct RustEvidence {
    pub(crate) snapshot: RuntimeSnapshot,
    pub(crate) phases: Vec<CoveragePhase>,
}

/// The manifest and the probe layout stay fixed while a batch of tests
/// is read. Share their lookups, keeping observations local to each attempt.
pub(crate) struct EvidenceIndex<'a> {
    /// What a test can hit, in order: a test's hits are places in this list.
    names: std::sync::Arc<[String]>,
    /// The place of each point and branch alternative.
    places: FastMap<&'a str, u32>,
    asserting: FastMap<&'a str, &'a crate::coverage_report::PointMeta>,
    decisions: FastMap<&'a str, IndexedDecision<'a>>,
}

struct IndexedDecision<'a> {
    meta: &'a crate::coverage_report::DecisionMeta,
    /// The places of its outcomes, false and true.
    outcomes: [u32; 2],
}

impl<'a> EvidenceIndex<'a> {
    pub(crate) fn new(manifest: &'a CoverageManifest) -> Self {
        let known = manifest.points.iter().map(|point| point.id.as_str());
        let known = known.chain(manifest_alternatives(manifest));
        let outcome = |id: &str, outcome| format!("{id}:outcome:{outcome}");
        let mut names = known
            .clone()
            .map(str::to_owned)
            .chain(
                manifest
                    .decisions
                    .iter()
                    .flat_map(|decision| [false, true].map(|value| outcome(&decision.id, value))),
            )
            .collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        let by_name = names.iter().map(String::as_str).zip(0..);
        let by_name = by_name.collect::<FastMap<_, u32>>();
        let places = known.map(|id| (id, by_name[id])).collect();
        let decisions = manifest.decisions.iter().map(|meta| {
            let outcomes = [false, true].map(|value| by_name[outcome(&meta.id, value).as_str()]);
            (meta.id.as_str(), IndexedDecision { meta, outcomes })
        });
        let decisions = decisions.collect();
        Self {
            names: names.into(),
            places,
            // An assertion in test code names a site outside the measured points.
            asserting: manifest
                .points
                .iter()
                .chain(&manifest.assertion_sites)
                .map(|point| (point.id.as_str(), point))
                .collect(),
            decisions,
        }
    }
}

pub(crate) fn snapshot_reader(
    project: &PreparedRustProject,
) -> impl Fn(&Path, &str) -> Result<(RustEvidence, Vec<EventRef>), RustTestRunnerError> + '_ {
    let index = EvidenceIndex::new(&project.manifest);
    let probes = &project.probes;
    move |directory, attempt| {
        // Evidence files are named by the instrumentation that wrote them. A
        // test may build and run a program instrumented on its own -- a fixture
        // prepared inside the instrumented workspace -- and that program
        // inherits the evidence directory; its obligations are not this run's.
        let regions = read_rust_region_directory(directory, &probes.token, probes)
            .map_err(|error| RustTestRunnerError::Probe(error.to_string()))?
            .into_iter()
            .map(|(_, observations)| observations);
        dense_regions(&index, regions, attempt)
    }
}

/// Every branch alternative of `manifest`, by id.
fn manifest_alternatives(manifest: &CoverageManifest) -> impl Iterator<Item = &str> + Clone {
    manifest.branches.iter().flat_map(|branch| {
        branch
            .alternatives
            .iter()
            .map(|alternative| alternative.id.as_str())
    })
}

/// A later match arm records a missed hit for earlier arms, even those
/// excluded by cfg. Read every record in order on both fresh and reused
/// builds so assertion positions agree. Once the gates are settled, drop
/// the hits and events for alternatives no selected binary compiled.
fn drop_settled_alternatives(
    results: &mut [RawTestResult],
    events: &mut AttemptEvents,
    measured: &CoverageManifest,
    settled: &CoverageManifest,
) {
    let kept = manifest_alternatives(settled).collect::<FastSet<_>>();
    let dropped = manifest_alternatives(measured)
        .filter(|id| !kept.contains(id))
        .collect::<FastSet<_>>();
    if dropped.is_empty() {
        return;
    }
    // A test's record, taken out, settled beside the others and put back.
    let taken = results
        .iter_mut()
        .map(|raw| {
            let snapshot = std::mem::take(&mut raw.runtime[0]);
            std::sync::Mutex::new((snapshot, events.take(raw)))
        })
        .collect::<Vec<_>>();
    crate::threads::parallel_map(&taken, |record| {
        let (snapshot, witnessed) = &mut *record.lock().expect("no other holds it");
        retain_measured(snapshot, witnessed, &dropped);
    });
    for (raw, record) in results.iter_mut().zip(taken) {
        let (snapshot, witnessed) = record.into_inner().expect("settling panics nowhere");
        raw.runtime[0] = snapshot;
        events.keep(raw, witnessed);
    }
}

// Settling a cfg gate may remove an earlier hit. Remap every surviving
// reference while the original positions are known. Decision references
// point into a separate table.
fn retain_measured(
    snapshot: &mut RuntimeSnapshot,
    witnessed: &mut Vec<EventRef>,
    dropped: &FastSet<&str>,
) {
    if !witnessed.is_empty() {
        let mut kept = 0;
        let mut numbers = Vec::new();
        let mut keep = |id: &str| {
            let include = !dropped.contains(id);
            numbers.push(include.then_some(kept));
            kept += i64::from(include);
            include
        };
        snapshot.hits.retain(&mut keep);
        witnessed.retain_mut(|EventRef { reference, .. }| {
            if *reference < 0 {
                return true;
            }
            if let Some(new) = numbers[*reference as usize] {
                *reference = new;
                return true;
            }
            false
        });
    } else {
        snapshot.hits.retain(|id| !dropped.contains(id));
    }
    snapshot
        .events
        .retain(|event| event.event_type != "hit" || !dropped.contains(event.id.as_str()));
}

/// Each region retains its record order. The attempt names its assertion
/// phases because every process numbers its own records from one.
pub(crate) fn snapshot_regions<'r>(
    index: &EvidenceIndex<'_>,
    regions: impl IntoIterator<Item = Vec<crate::rust_runtime::RustProbeEntry<'r>>>,
    attempt: &str,
) -> Result<RustEvidence, RustTestRunnerError> {
    let (mut evidence, events) = dense_regions(index, regions, attempt)?;
    expand_events(&mut evidence.snapshot, &evidence.phases, events);
    Ok(evidence)
}

fn expand_events(snapshot: &mut RuntimeSnapshot, phases: &[CoveragePhase], events: Vec<EventRef>) {
    let vectors = snapshot
        .decisions
        .iter()
        .flat_map(|d| d.vectors.iter().map(|v| (&d.id, v)))
        .collect::<Vec<_>>();
    let hits = snapshot.hits.iter().collect::<Vec<_>>();
    snapshot.events.extend(events.into_iter().map(
        |EventRef {
             phase: at,
             sequence: timestamp_ms,
             reference,
         }| {
            let (id, vector, event_type) = if reference < 0 {
                let (id, v) = vectors[(!reference) as usize];
                (id.clone(), Some(v.clone()), "decision")
            } else {
                (hits[reference as usize].to_owned(), None, "hit")
            };
            RuntimeEvent {
                event_type: event_type.into(),
                environment: "server".into(),
                phase_id: Some(phases[at].id.clone()),
                timestamp_ms,
                id,
                vector,
            }
        },
    ));
}

/// Give each observation its index in the test's sorted set of hits.
/// Outcome hits share slot zero, which no event reads.
fn number_hits(names: usize, mut hits: Vec<(u32, i64)>, references: &mut [i64]) -> Vec<u32> {
    // For a small test in a large project sorting can touch less memory
    // than scanning a bit for every possible hit.
    if hits.len() < names.div_ceil(64) {
        hits.sort_unstable_by_key(|hit| hit.0);
        let mut distinct = Vec::with_capacity(hits.len());
        for (place, sequence) in hits {
            if distinct.last() != Some(&place) {
                distinct.push(place);
            }
            references[sequence as usize] = (distinct.len() - 1) as i64;
        }
        return distinct;
    }
    let mut seen = crate::hits::Marks::new(names);
    for &(place, _) in &hits {
        seen.mark(place);
    }
    {
        let rank = seen.ranks();
        for (place, sequence) in hits {
            references[sequence as usize] = rank(place) as i64;
        }
    }
    seen.ordered()
}

fn dense_regions<'r>(
    index: &EvidenceIndex<'_>,
    regions: impl IntoIterator<Item = Vec<crate::rust_runtime::RustProbeEntry<'r>>>,
    attempt: &str,
) -> Result<(RustEvidence, Vec<EventRef>), RustTestRunnerError> {
    let EvidenceIndex {
        names,
        places,
        asserting,
        decisions,
    } = index;
    // Hit order in the snapshot is lexical. Events keep observation order,
    // including observations from other regions of this attempt.
    let mut hits = Vec::new();
    let mut values = BTreeMap::<String, BTreeSet<String>>::new();
    let mut vectors = Vec::new();
    // Records a thread wrote since its last assertion. An assertion witnesses
    // its own thread's records and no other's: a test that spawns threads
    // interleaves them in one file.
    let mut pending = BTreeMap::<u64, Vec<i64>>::new();
    let mut rows = Vec::new();
    let mut phases = Vec::new();
    // Records carry no clock. The order they were written in is what matters,
    // and a sequence number preserves exactly that.
    let mut references = vec![0_i64];
    for observations in regions {
        references.reserve(observations.len());
        hits.reserve(observations.len());
        for entry in observations {
            let sequence = references.len() as i64;
            references.push(0);
            let thread = entry.thread;
            match entry.observation {
                // A value probe's outcome is a value the weak report reads,
                // never a point covered.
                RustProbeObservation::Hit { id } if id.starts_with("rs:value:") => {
                    let (site, outcome) = id
                        .split_once('#')
                        .expect("a value probe's id names its outcome");
                    values
                        .entry(site.to_owned())
                        .or_default()
                        .insert(outcome.to_owned());
                }
                RustProbeObservation::Hit { id } => {
                    let Some(place) = places.get(id) else {
                        return Err(RustTestRunnerError::UnknownProbe(id.into()));
                    };
                    hits.push((*place, sequence));
                    pending.entry(thread).or_default().push(sequence);
                }
                RustProbeObservation::Decision {
                    id,
                    values,
                    outcome,
                } => {
                    let Some(IndexedDecision { meta, outcomes }) = decisions.get(id) else {
                        return Err(RustTestRunnerError::UnknownProbe(id.into()));
                    };
                    if values.len() != meta.conditions.len() {
                        return Err(RustTestRunnerError::InvalidVector {
                            id: id.into(),
                            expected: meta.conditions.len(),
                            actual: values.len(),
                        });
                    }
                    // Outcome hits enter the test's set. The assertion
                    // witnesses the vector, not a second hit event.
                    hits.push((outcomes[usize::from(outcome)], 0));
                    vectors.push((id, values, outcome, sequence));
                    pending.entry(thread).or_default().push(sequence);
                }
                RustProbeObservation::Assertion { id } => {
                    // The marker names the statement that asserts: a point
                    // of this manifest, or an assertion site in test code.
                    let Some(point) = asserting.get(id) else {
                        return Err(RustTestRunnerError::UnknownProbe(id.into()));
                    };
                    let witnessed = pending.entry(thread).or_default();
                    let phase_id = format!("{attempt}:assertion:{sequence}");
                    phases.push(CoveragePhase {
                        id: phase_id,
                        kind: "assertion".into(),
                        operation: format!(
                            "Rust assertion at {}:{}:{}",
                            point.file, point.line, point.column
                        ),
                        source: Some(point.source.clone()),
                        caused_by_phase_id: None,
                        started_at_ms: witnessed.first().copied().unwrap_or(sequence),
                        ended_at_ms: Some(sequence),
                        // Reaching the marker is the proof: a failing
                        // assertion panics before it.
                        status: Some("passed".into()),
                        error: None,
                    });
                    rows.extend(witnessed.drain(..).map(|r| (phases.len() - 1, r)));
                }
            }
        }
    }
    let distinct = number_hits(names.len(), hits, &mut references);
    // Equal vectors share a reference regardless of their observation order.
    vectors.sort_unstable_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
    let mut decision_snapshots = Vec::<DecisionSnapshot>::new();
    let mut count = 0_i64;
    for (id, values, outcome, sequence) in vectors {
        if decision_snapshots.last().is_none_or(|d| d.id != id) {
            decision_snapshots.push(DecisionSnapshot {
                id: id.into(),
                vectors: Vec::new(),
            });
        }
        let current = &mut decision_snapshots
            .last_mut()
            .expect("decision inserted")
            .vectors;
        let vector = McdcVector { values, outcome };
        if current.last() != Some(&vector) {
            current.push(vector);
            count += 1;
        }
        references[sequence as usize] = -count;
    }
    let mut witnessed = rows
        .into_iter()
        .map(|(phase, sequence)| EventRef {
            phase,
            sequence,
            reference: references[sequence as usize],
        })
        .collect();
    let mut snapshot = RuntimeSnapshot {
        decisions: decision_snapshots,
        hits: Hits::at(names, distinct),
        logicals: Vec::new(),
        comparisons: values
            .into_iter()
            .map(
                |(id, outcomes)| crate::coverage_report::ComparisonSnapshot {
                    id,
                    outcomes: outcomes.into_iter().collect(),
                },
            )
            .collect(),
        ..Default::default()
    };
    // A wide vector does not fit the archive's ternary key. In that case
    // write ordinary events for this attempt as before.
    if snapshot
        .decisions
        .iter()
        .flat_map(|d| &d.vectors)
        .any(|v| v.values.len() > 30)
    {
        expand_events(&mut snapshot, &phases, std::mem::take(&mut witnessed));
    }
    Ok((RustEvidence { snapshot, phases }, witnessed))
}

pub(crate) fn rust_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "rust".into(),
        variant: "rust-owned-probes-v1".into(),
        name: "supercov-rust-owned-v1".into(),
        completeness_meaning: "Every semantics-proven Rust obligation in the owned source denominator was observed; explicit manifest limitations identify unmeasured Rust surfaces.".into(),
        measured: vec![
            "owned Rust statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact process-per-libtest attribution".into(),
            "exact process-per-doctest attribution".into(),
            "evidence a passing assertion of the same thread witnessed".into(),
        ],
        not_measured: vec![
            "macro-expanded and generated Rust code".into(),
            "const-evaluated code and unsupported structural branch probes".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// The user's RUSTFLAGS, then a cap so the HOST crate's lint policy cannot
/// reject generated sources: serde builds with `#![deny(warnings)]`, and
/// http's `if ({ frame ... })` decision wrapping trips `unused_parens` into a
/// hard error under it. The user's own `cargo test` runs are unaffected.
/// The stack an instrumented test thread gets. Probes add stack to every
/// frame -- a decision frame, a `?` operand copied through its probe, a
/// wrapper's temporaries -- and a test that recurses to a depth chosen against
/// the default 2 MiB (serde_json's recursion-limit test) overflows under
/// instrumentation. libtest sizes test threads from `RUST_MIN_STACK`, so an
/// instrumented process gets 16 MiB unless the user chose a size. The
/// reservation is virtual; only touched pages cost memory.
pub(crate) fn instrumented_stack_environment() -> Vec<(&'static str, &'static str)> {
    stack_environment(std::env::var_os("RUST_MIN_STACK").is_some())
}

/// `instrumented_stack_environment`, knowing whether the user chose a size.
fn stack_environment(chosen: bool) -> Vec<(&'static str, &'static str)> {
    if chosen {
        Vec::new()
    } else {
        vec![("RUST_MIN_STACK", "16777216")]
    }
}

/// One path the selected toolchain reports through `rustc --print`: the
/// toolchain the command names with `+toolchain`, else the one rustup picks
/// in the workspace, as it does for Cargo there.
fn rustc_print_path(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
    request: &str,
) -> Result<PathBuf, RustTestRunnerError> {
    let selector = invocation.arguments[..invocation.command_position()]
        .iter()
        .find(|argument| argument.starts_with('+'));
    let output = Command::new("rustc")
        .args(selector)
        .args(["--print", request])
        .current_dir(&project.workspace_root)
        // fault-site: rust-test-runner.rustc-print-path
        .launch_output()
        .map_err(|error| {
            RustTestRunnerError::Launch(format!("rustc --print {request}: {error}"))
        })?;
    if !output.status.success() {
        return Err(RustTestRunnerError::Launch(format!(
            "rustc --print {request} exited with {}",
            output.status
        )));
    }
    Ok(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

/// The selected toolchain's sysroot, as `rustc --print sysroot` reports it.
pub(crate) fn rustc_sysroot(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
) -> Result<PathBuf, RustTestRunnerError> {
    rustc_print_path(project, invocation, "sysroot")
}

/// The directory holding the toolchain's own dynamic libraries
/// (`<sysroot>/lib/rustlib/<host>/lib`), where libstd's dylib lives; the
/// plain `<sysroot>/lib` no longer holds it.
pub(crate) fn rustc_target_libdir(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
) -> Result<PathBuf, RustTestRunnerError> {
    rustc_print_path(project, invocation, "target-libdir")
}

/// The dynamic library search path Cargo gives a test binary it runs: the
/// artifact's own directories and the toolchain's target library directory.
/// A proc-macro crate's test harness links libstd dynamically -- async-trait's
/// and serde_derive's cannot even list their tests without this -- and any
/// dylib dependency is found the same way. The user's own path follows.
pub(crate) fn dynamic_library_environment(
    target_libdir: &Path,
    executable: &Path,
) -> Vec<(&'static str, OsString)> {
    library_path_environment(
        target_libdir,
        executable,
        std::env::var_os(LIBRARY_PATH_VARIABLE),
    )
}

/// The variable a platform's loader searches for libraries.
#[cfg(target_os = "macos")]
const LIBRARY_PATH_VARIABLE: &str = "DYLD_FALLBACK_LIBRARY_PATH";
#[cfg(windows)]
const LIBRARY_PATH_VARIABLE: &str = "PATH";
#[cfg(not(any(target_os = "macos", windows)))]
const LIBRARY_PATH_VARIABLE: &str = "LD_LIBRARY_PATH";

/// `dynamic_library_environment`, with the user's own path, `existing`.
fn library_path_environment(
    target_libdir: &Path,
    executable: &Path,
    existing: Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let variable = LIBRARY_PATH_VARIABLE;
    let mut entries = Vec::new();
    if let Some(deps) = executable.parent() {
        entries.push(deps.to_path_buf());
        if let Some(profile) = deps.parent() {
            entries.push(profile.to_path_buf());
        }
    }
    entries.push(target_libdir.to_path_buf());
    if let Some(existing) = existing {
        entries.extend(std::env::split_paths(&existing));
    }
    match std::env::join_paths(entries) {
        Ok(value) => vec![(variable, value)],
        Err(_) => Vec::new(),
    }
}

/// What every Cargo build of a run has in its environment beside the user's
/// own: `environment_for_plan`, with the configuration read for it.
pub(crate) fn build_environment(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
) -> Vec<(String, String)> {
    let plan = crate::rust_cargo_configuration::resolve_cargo_runner_plan(
        &project.workspace_root,
        &project.workspace_root,
        invocation,
    );
    environment_for_plan(project, plan.as_ref().ok())
}

/// The flags for rustc (`flags_for_plan`) and, where nobody says how much
/// debug information the tests are built with, no more than a backtrace
/// reads: files, lines and functions, inlined ones too. What is left out,
/// types and variables, is for a debugger, and took up to a fifth of a run
/// after an edit. Line tables alone would name functions without their paths.
pub(crate) fn environment_for_plan(
    project: &PreparedRustProject,
    plan: Option<&crate::rust_cargo_configuration::RustCargoRunnerPlan>,
) -> Vec<(String, String)> {
    let left_open =
        plan.is_some_and(|plan| !plan.says_debug) && !manifest_says_debug(&project.workspace_root);
    std::iter::once(("RUSTFLAGS", flags_for_plan(project, plan)))
        .chain(left_open.then(|| ("CARGO_PROFILE_DEV_DEBUG", "1".to_owned())))
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

/// Whether the workspace's manifest says how much debug information the
/// tests are built with, for all packages: `[profile.test]` or, where that
/// says nothing, `[profile.dev]`. One that cannot be read may say it.
fn manifest_says_debug(workspace: &Path) -> bool {
    // fault-site: rust-test-runner.read-manifest
    fs::read_to_string(workspace.join("Cargo.toml"))
        .ok()
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        .is_none_or(|manifest| {
            ["dev", "test"].into_iter().any(|name| {
                manifest
                    .get("profile")
                    .and_then(|profiles| profiles.get(name))
                    .and_then(|profile| profile.get("debug"))
                    .is_some()
            })
        })
}

/// The compiler's flags for what Supercov builds: the project's own, with no
/// lint reported. What is compiled is the rewritten source, and a lint on it
/// is about Supercov's text: `cargo nextest run`, which shows its build,
/// printed five warnings of unnecessary parentheses for a ten-line file, each
/// quoting a line of probes. A project that denies warnings still builds.
///
/// Building for wasm, lints are capped at `warn` instead: Cargo learns which
/// crate types a target supports from rustc's "dropping unsupported crate
/// type" warnings, and wasm32 drops `dylib` and `proc-macro`, so with every
/// lint allowed it cannot read the answer and stops. The probes'
/// parentheses, the one lint they raise, are allowed by name.
fn flags_for_plan(
    project: &PreparedRustProject,
    plan: Option<&crate::rust_cargo_configuration::RustCargoRunnerPlan>,
) -> String {
    let wasm = plan.is_some_and(|plan| {
        plan.targets
            .iter()
            .any(|target| target.target.starts_with("wasm"))
    });
    // `RUSTFLAGS` replaces the flags Cargo's configuration gives rustc
    // (`build.rustflags`, `target.<triple>.rustflags`), so where the user set
    // none, the configuration's come first.
    let mut rustflags = std::env::var("RUSTFLAGS").unwrap_or_else(|_| {
        plan.and_then(|plan| plan.rustflags.as_deref())
            .unwrap_or_default()
            .join(" ")
    });
    if !rustflags.is_empty() {
        rustflags.push(' ');
    }
    rustflags.push_str(if wasm {
        "--cap-lints=warn -A unused_parens"
    } else {
        "--cap-lints=allow"
    });
    if let Some(dir) = project.collector_directory() {
        rustflags.push_str(&format!(" --cfg={} ", crate::rust_runtime::COLLECTOR_CFG));
        rustflags.push_str(&crate::rust_runtime::collector_flags(&dir).join(" "));
    }
    rustflags
}

pub(crate) fn io_error(error: impl std::fmt::Display) -> RustTestRunnerError {
    RustTestRunnerError::Io(error.to_string())
}

/// A libtest case that exited cleanly but ran nothing, or ran its one test as
/// ignored, was skipped rather than passed.
/// Cargo's line for a test binary: `Running unittests src/lib.rs (target/…)`.
/// The source is named from its package and the binary from the workspace, as
/// Cargo names them.
fn running_line(
    workspace: &Path,
    target: &Path,
    artifact: &TestArtifact,
    coloured: bool,
) -> String {
    // Both as text with one separator and no `\\?\` prefix, which Windows
    // puts on one of them and not the other: the source then came out
    // whole and with `/`, `tests/outside.rs` where Cargo writes
    // `tests\outside.rs`.
    let text = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        text.strip_prefix("//?/").unwrap_or(&text).to_owned()
    };
    let package = text(&artifact.package_directory);
    let package = package
        .strip_prefix(&text(workspace))
        .map_or("", |inside| inside.trim_matches('/'));
    let source = artifact
        .source
        .strip_prefix(package)
        .map_or(artifact.source.as_str(), |local| {
            local.trim_start_matches('/')
        })
        .split('/')
        .collect::<PathBuf>();
    // Supercov builds into a target directory of its own; the binary is named
    // where Cargo would have put it.
    let executable = artifact.executable.strip_prefix(target).map_or_else(
        |_| artifact.executable.clone(),
        |built| Path::new("target").join(built),
    );
    format!(
        "{} {}{} ({})",
        if coloured {
            "\u{1b}[1m\u{1b}[92m     Running\u{1b}[0m"
        } else {
            "     Running"
        },
        if artifact.kind == "integration" {
            ""
        } else {
            "unittests "
        },
        source.display(),
        cargo_path(&executable.display().to_string(), std::path::MAIN_SEPARATOR)
    )
}

/// A path as Cargo prints it. Cargo's per-unit build directory
/// (`target/debug/build/<package>/<hash>/out/...`) names the package and its
/// hash as one component, so on Windows Cargo prints them with a `/` between
/// them and `\` everywhere else: Supercov's line printed `\` there too, and
/// differed from Cargo's.
fn cargo_path(text: &str, separator: char) -> String {
    let hash = |part: &str| part.len() == 16 && part.bytes().all(|byte| byte.is_ascii_hexdigit());
    let parts = text.split(separator).collect::<Vec<_>>();
    let mut printed = parts[0].to_owned();
    for (index, part) in parts.iter().enumerate().skip(1) {
        let unit = index >= 2 && parts[index - 2] == "build" && hash(part);
        printed.push(if unit { '/' } else { separator });
        printed.push_str(part);
    }
    printed
}

/// Whether Cargo colours its own lines: as `--color` or `CARGO_TERM_COLOR`
/// says, and otherwise when they go to a terminal that has not asked for
/// none.
fn cargo_colours(invocation: &CargoTestInvocation) -> bool {
    use std::io::IsTerminal;
    cargo_colour_choice(
        colour_flag(&invocation.arguments).as_deref(),
        &|name| std::env::var(name).ok(),
        std::io::stderr().is_terminal(),
    )
}

/// What Cargo decides from what was asked (`--color`, or else
/// `CARGO_TERM_COLOR`), its environment, and whether its lines go to a
/// terminal.
fn cargo_colour_choice(
    asked: Option<&str>,
    variable: &dyn Fn(&str) -> Option<String>,
    terminal: bool,
) -> bool {
    let set = |name: &str| variable(name).filter(|value| !value.is_empty());
    let asked = asked.map(str::to_owned).or_else(|| set("CARGO_TERM_COLOR"));
    match asked.as_deref() {
        Some("always") => true,
        Some("never") => false,
        // As Cargo decides it when left to: forced, refused, and otherwise
        // for a terminal that can show colours.
        _ if set("CLICOLOR_FORCE").is_some_and(|value| value != "0") => true,
        _ if set("NO_COLOR").is_some() || set("CLICOLOR").is_some_and(|value| value == "0") => {
            false
        }
        _ => shows_colours(terminal, set("TERM").as_deref()),
    }
}

/// Whether libtest colours its results: as its own `--color` says, and
/// otherwise when they go to a terminal that can show colours. A test's
/// process writes to a pipe, so it is told.
fn libtest_colours(invocation: &CargoTestInvocation) -> bool {
    use std::io::IsTerminal;
    match colour_flag(&invocation.runner_arguments).as_deref() {
        Some("always") => true,
        Some("never") => false,
        _ => shows_colours(
            std::io::stdout().is_terminal(),
            std::env::var("TERM").ok().as_deref(),
        ),
    }
}

/// `--color=<when>` or `--color <when>`, as Cargo and libtest both take it.
fn colour_flag(arguments: &[String]) -> Option<String> {
    arguments.iter().enumerate().find_map(|(index, argument)| {
        argument
            .strip_prefix("--color=")
            .map(str::to_owned)
            .or_else(|| (argument == "--color").then(|| arguments.get(index + 1).cloned())?)
    })
}

/// Whether output to this stream can be coloured: a terminal whose `TERM`
/// is not empty or `dumb` (Windows consoles need no `TERM`).
fn shows_colours(terminal: bool, term: Option<&str>) -> bool {
    #[cfg(windows)]
    {
        let _ = term;
        terminal
    }
    #[cfg(not(windows))]
    {
        terminal && term.is_some_and(|term| !term.is_empty() && term != "dumb")
    }
}

/// `cargo test -q`.
pub(crate) fn cargo_quiet(invocation: &CargoTestInvocation) -> bool {
    invocation.arguments[invocation.command_position() + 1..]
        .iter()
        .any(|argument| matches!(argument.as_str(), "-q" | "--quiet"))
}

/// libtest's own `-q` or `--format terse`: a character for each test.
pub(crate) fn libtest_quiet(invocation: &CargoTestInvocation) -> bool {
    let runner = &invocation.runner_arguments;
    runner
        .iter()
        .any(|argument| matches!(argument.as_str(), "-q" | "--quiet" | "--format=terse"))
        || runner
            .windows(2)
            .any(|pair| pair[0] == "--format" && pair[1] == "terse")
}

pub(crate) fn libtest_skipped(exit: i32, stdout: &str) -> bool {
    exit == 0 && (stdout.contains("running 0 tests") || stdout.contains("; 1 ignored;"))
}

/// Limitation IDs are unique across a declaration, so each runner names its
/// own: the libtest runner keeps the original IDs, rustdoc's carry its name.
fn rust_runner_limitations(runner: &str) -> Vec<FrontendLimitation> {
    let prefix = if runner == "rust-libtest" {
        "rust".to_owned()
    } else {
        runner.to_owned()
    };
    vec![
        FrontendLimitation {
            id: format!("{prefix}-action-linkage-unavailable"),
            scopes: vec![FrontendLimitationScope::Action],
            reason: "Rust test frameworks expose no general action lifecycle".into(),
        },
        FrontendLimitation {
            id: format!("{prefix}-assertion-linkage-unavailable"),
            scopes: vec![FrontendLimitationScope::Assertion],
            reason: "assertion macros do not expose a stable per-assertion success lifecycle"
                .into(),
        },
    ]
}

pub(crate) fn rust_runner_declaration(runner: &str) -> FrontendRunnerDeclaration {
    FrontendRunnerDeclaration {
        runner: runner.into(),
        execution_model: ExecutionModel::ProcessPerTest,
        attribution: FrontendAttribution {
            run: AttributionPrecision::Exact,
            worker: AttributionPrecision::Exact,
            test: AttributionPrecision::Exact,
            retry: AttributionPrecision::Exact,
            phase: AttributionPrecision::Exact,
            action: AttributionPrecision::Unavailable,
            assertion: AttributionPrecision::Unavailable,
        },
        limitations: rust_runner_limitations(runner),
    }
}

/// Update the build's manifest in place and return the files it declined.
///
/// A file of a crate that was built is behind a `#[cfg]` that was off, as the
/// module of a feature may be: no test of this build could run it, so nothing
/// is owed for it, as for an item left out so (`settle_cfg_gates`). What a
/// crate that was not built has stays in the manifest, as `unmeasured`: that is
/// what the report reads to take an obligation out of the covered/uncovered
/// denominator without pretending it was never there.
fn decline_uncompiled_sources(
    project: &mut PreparedRustProject,
    also_compiled: &BTreeSet<String>,
) -> BTreeSet<String> {
    // A cached build has already accounted for the files Cargo compiled.
    // It has no crate roots to match against, so walking target cannot
    // change its scope. Each run still settles its own cfg gates below.
    if project.crate_roots.is_empty() {
        return BTreeSet::new();
    }
    let Some(compiled) = crate::rust_project::compiled_sources_for_build(
        &project.workspace_root,
        &project.target_directory,
        project.probes.depinfo_marker.as_deref(),
    ) else {
        return BTreeSet::new();
    };
    let declined = project
        .source_files
        .iter()
        .filter(|file| !compiled.contains(*file) && !also_compiled.contains(*file))
        .cloned()
        .collect::<BTreeSet<_>>();
    // Depinfo that accounts for no crate root at all is depinfo this run did
    // not produce; declining on it would empty the denominator.
    if declined.is_empty()
        || project
            .crate_roots
            .iter()
            .all(|root| !compiled.contains(root))
    {
        return BTreeSet::new();
    }
    let left_out = project
        .probes
        .crates
        .values()
        .filter(|files| files.iter().any(|file| compiled.contains(file)))
        .flatten()
        .filter(|file| declined.contains(*file))
        .collect::<BTreeSet<_>>();
    let manifest = &mut project.manifest;
    let removed = manifest
        .points
        .iter()
        .map(|point| (&point.id, &point.file))
        .chain(manifest.decisions.iter().map(|it| (&it.id, &it.file)))
        .chain(manifest.branches.iter().map(|it| (&it.id, &it.file)))
        .filter(|(_, file)| left_out.contains(file))
        .map(|(id, _)| id.clone())
        .collect::<BTreeSet<_>>();
    manifest
        .points
        .retain(|point| !left_out.contains(&point.file));
    manifest
        .decisions
        .retain(|decision| !left_out.contains(&decision.file));
    manifest
        .branches
        .retain(|branch| !left_out.contains(&branch.file));
    manifest.unmeasured.retain(|id| !removed.contains(id));
    let mut unmeasured = manifest.unmeasured.iter().cloned().collect::<BTreeSet<_>>();
    unmeasured.extend(
        manifest
            .points
            .iter()
            .filter(|point| declined.contains(&point.file))
            .map(|point| point.id.clone()),
    );
    unmeasured.extend(
        manifest
            .decisions
            .iter()
            .filter(|decision| declined.contains(&decision.file))
            .map(|decision| decision.id.clone()),
    );
    unmeasured.extend(
        manifest
            .branches
            .iter()
            .filter(|branch| declined.contains(&branch.file))
            .map(|branch| branch.id.clone()),
    );
    manifest.unmeasured = unmeasured.into_iter().collect();
    // A boundary declared inside a file that was never compiled says nothing.
    manifest.limitations.retain(|limitation| {
        limitation
            .get("file")
            .and_then(|file| file.as_str())
            .is_none_or(|file| !declined.contains(file))
    });
    // And the scope says so, file by file.
    if let Some(entries) = manifest
        .scope
        .as_mut()
        .and_then(|scope| scope.get_mut("entries"))
        .and_then(serde_json::Value::as_array_mut)
    {
        // Never empty: the declined files are sources the scope lists.
        entries
            .iter_mut()
            .filter_map(serde_json::Value::as_object_mut)
            .for_each(|entry| {
                let named = entry
                    .get("file")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|file| declined.contains(file));
                if named {
                    entry.insert("status".into(), "excluded".into());
                    entry.insert(
                        "reason".into(),
                        crate::rust_project::RUST_NOT_COMPILED.into(),
                    );
                }
            });
    }
    declined
}

/// Take out the code a `#[cfg]` kept from every build that ran. Each crate's
/// runtime wrote what `cfg!` said of the predicates in its files; code no
/// build compiled could never have run, as the code of a file no build read
/// (`decline_uncompiled_sources`). A gate no process of its crate answered
/// for stays counted, and is said to.
fn settle_cfg_gates(
    project: &PreparedRustProject,
    evidence_root: &Path,
    diagnostics: &mut dyn Write,
) -> Result<CoverageManifest, RustTestRunnerError> {
    let probes = &project.probes;
    if probes.cfgs.is_empty() {
        return Ok(project.manifest.clone());
    }
    let settled =
        crate::rust_runtime::read_rust_cfg_settlement(evidence_root, &probes.token, probes)
            .map_err(|error| RustTestRunnerError::Probe(error.to_string()))?;
    settle_cfg_gates_with(&project.manifest, probes, &settled, diagnostics)
}

/// `settle_cfg_gates` with what the builds said already gathered: a byte per
/// gate, bit 0 left out somewhere, bit 1 built somewhere.
pub(crate) fn settle_cfg_gates_with(
    manifest: &CoverageManifest,
    probes: &crate::rust_instrumenter::RustProbeLayout,
    settled: &[u8],
    diagnostics: &mut dyn Write,
) -> Result<CoverageManifest, RustTestRunnerError> {
    let mut manifest = manifest.clone();
    let left_out = probes
        .cfgs
        .iter()
        .zip(settled)
        .filter(|(_, bits)| **bits == 1)
        .map(|(gate, _)| gate)
        .collect::<Vec<_>>();
    let removed = left_out
        .iter()
        .flat_map(|gate| gate.obligations.iter().map(String::as_str))
        .collect::<BTreeSet<_>>();
    let unanswered = probes
        .cfgs
        .iter()
        .zip(settled)
        .filter(|(gate, bits)| {
            **bits == 0
                && gate
                    .obligations
                    .iter()
                    .any(|id| !removed.contains(id.as_str()))
        })
        .map(|(gate, _)| gate)
        .collect::<Vec<_>>();
    let place = |gate: &&crate::rust_instrumenter::RustCfgGate| {
        format!("{}:{} cfg({})", gate.file, gate.line, gate.predicate)
    };
    let listed = |gates: &[&crate::rust_instrumenter::RustCfgGate]| {
        let mut text = gates
            .iter()
            .take(3)
            .map(place)
            .collect::<Vec<_>>()
            .join(", ");
        if gates.len() > 3 {
            text.push_str(", ...");
        }
        text
    };
    if !left_out.is_empty() {
        writeln!(
            diagnostics,
            "[supercov] {} item(s) behind a #[cfg] no build compiled are outside the denominator: {}",
            left_out.len(),
            listed(&left_out)
        )
        .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    }
    if !unanswered.is_empty() {
        writeln!(
            diagnostics,
            "[supercov] {} item(s) behind a #[cfg] are counted though no test ran code of their crate to show whether it was built: {}",
            unanswered.len(),
            listed(&unanswered)
        )
        .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    }
    if removed.is_empty() {
        return Ok(manifest);
    }
    manifest
        .points
        .retain(|point| !removed.contains(point.id.as_str()));
    manifest
        .decisions
        .retain(|decision| !removed.contains(decision.id.as_str()));
    manifest
        .branches
        .retain(|branch| !removed.contains(branch.id.as_str()));
    manifest
        .unmeasured
        .retain(|id| !removed.contains(id.as_str()));
    // A boundary declared inside code no build compiled says nothing.
    manifest.limitations.retain(|limitation| {
        let file = limitation.get("file").and_then(serde_json::Value::as_str);
        let line = limitation
            .get("line")
            .and_then(serde_json::Value::as_u64)
            .map(|line| line as usize);
        !left_out.iter().any(|gate| {
            file == Some(gate.file.as_str())
                && line.is_some_and(|line| (gate.line..=gate.end_line).contains(&line))
        })
    });
    Ok(manifest)
}

/// The manifest's structural limitation IDs, as the declaration references them.
pub(crate) fn structural_limitations(manifest: &CoverageManifest) -> Vec<String> {
    manifest
        .limitations
        .iter()
        .filter_map(|item| {
            item.get("id")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        })
        .collect()
}

/// The files of the crates `keys` names.
fn worker_files(project: &PreparedRustProject, keys: &BTreeSet<String>) -> BTreeSet<String> {
    keys.iter()
        .filter_map(|key| project.probes.crates.get(key))
        .flatten()
        .cloned()
        .collect()
}

/// A Rust Worker's code runs in Cloudflare's runtime, and only when a test
/// starts it with `wrangler dev`; plain `cargo test` compiles the crate and
/// never runs it. Where no test of the run did, its files are not measured,
/// and say why, rather than reading as code the tests missed.
///
/// Where tests did start `wrangler dev` and none loaded this crate's measured
/// build, the files name what they started, and why a configuration was left
/// unmeasured where it was. Returns each file left unmeasured, with why.
fn note_unrun_workers(
    project: &mut PreparedRustProject,
    built_crates: &BTreeSet<String>,
    remote: bool,
    started: &[String],
) -> Vec<(String, String)> {
    let mut started = started.to_vec();
    started.sort();
    started.dedup();
    let reason = if remote {
        "A Rust Worker started with `wrangler dev --remote`: it ran on Cloudflare's edge, where wrangler opens no inspector, so what it ran cannot be read; a test that starts it with `wrangler dev` measures it".to_owned()
    } else if started.is_empty() {
        "A Rust Worker: its code runs in Cloudflare's runtime, when a test starts it with `wrangler dev`, and no test of this run did".to_owned()
    } else {
        format!(
            "A Rust Worker no test's `wrangler dev` ran: the tests started {}, and none loaded a build of this crate's measured source; a configuration whose `[build]` builds the crate with worker-build, or whose `main` imports such a build, is measured. A build made before the run, such as a `build/` already in the project, is of the project's source: build the Worker in the measured command or its tests",
            started.join("; ")
        )
    };
    let ran = worker_files(project, built_crates);
    let unrun = worker_files(project, &project.probes.workers)
        .into_iter()
        .filter(|file| !ran.contains(file) && project.source_files.contains(file))
        .collect::<BTreeSet<_>>();
    // A reused build's manifest carries the notes of the run that built it;
    // which Workers ran, and why one did not, are this run's to say.
    project.manifest.limitations.retain(|limitation| {
        !limitation
            .get("id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| id.starts_with("rust-worker-not-run#"))
    });
    for file in &unrun {
        let id = format!("rust-worker-not-run#{file}");
        // The whole file: the report takes it out of the denominator and
        // says why, rather than counting its lines as gaps.
        project.manifest.limitations.push(serde_json::json!({
            "id": id,
            "kind": "source-scope",
            "file": file,
            "line": 1,
            "column": 0,
            "source": "",
            "reason": reason,
            "blocking": false,
            "wholeFile": true,
        }));
    }
    unrun
        .into_iter()
        .map(|file| (file, reason.clone()))
        .collect()
}

/// The first three of `files`, and `, ...` after them when there are more.
fn first_files<'a>(files: impl ExactSizeIterator<Item = &'a str>) -> String {
    let more = if files.len() > 3 { ", ..." } else { "" };
    format!("{}{more}", files.take(3).collect::<Vec<_>>().join(", "))
}

/// Count only what the compiler built and report which files it left out.
/// A module behind a disabled `#[cfg]` can be resolved without being
/// compiled, so it cannot be covered. A Rust Worker's crate counts
/// though `cargo test` may never compile it: worker-build does, when a test
/// starts the Worker, and runs that started different Workers have one
/// denominator. Asked once the tests have run: nextest and rustdoc build for
/// themselves, and before they did, the target held only what an earlier
/// build left (a cached target from before a file existed declined it).
fn exclude_uncompiled_sources(
    project: &mut PreparedRustProject,
    diagnostics: &mut dyn Write,
) -> Result<(), RustTestRunnerError> {
    let declined =
        decline_uncompiled_sources(project, &worker_files(project, &project.probes.workers));
    report_declined(&declined, diagnostics)
}

fn report_declined(
    declined: &BTreeSet<String>,
    diagnostics: &mut dyn Write,
) -> Result<(), RustTestRunnerError> {
    if declined.is_empty() {
        return Ok(());
    }
    writeln!(
        diagnostics,
        "[supercov] {} source file(s) this build did not compile are outside the denominator: {}",
        declined.len(),
        first_files(declined.iter().map(String::as_str)),
    )
    .map_err(|error| RustTestRunnerError::Io(error.to_string()))
}

/// Says, after the tests' own output, which Worker files the run could not
/// measure and why: they are out of the totals, and `runs check` refuses to
/// judge a run that left them unmeasured.
/// A note that cannot be written takes nothing from the run it is about.
fn report_unmeasured_workers(unmeasured: &[(String, String)], diagnostics: &mut dyn Write) {
    let Some((_, reason)) = unmeasured.first() else {
        return;
    };
    let _ = writeln!(
        diagnostics,
        "[supercov] not measured: {} Rust Worker file(s), {}. {reason}.",
        unmeasured.len(),
        first_files(unmeasured.iter().map(|(file, _)| file.as_str())),
    );
}

/// What `supercov -- cargo test … --no-run` leaves for the runs after it:
/// the instrumented test binaries, built as a run builds them, and the
/// manifest of what that build compiled.
#[derive(Debug)]
pub struct BuiltRustTests {
    pub manifest: CoverageManifest,
    pub artifact_files: Vec<PathBuf>,
    pub build_ms: f64,
}

/// Builds `command`'s libtest binaries as `run_prepared_rust_tests` does and
/// runs none of them. The manifest is the run's before any test reported:
/// the sources this build did not compile taken out, every `cfg` gate still
/// open, as a run that reuses the build finds it before its own tests settle
/// them. `command` is the one a run gives, without `--no-run`.
pub fn build_prepared_rust_tests(
    project: &PreparedRustProject,
    command: &[String],
    diagnostics: &mut dyn Write,
) -> Result<BuiltRustTests, RustTestRunnerError> {
    let invocation = cargo_invocation(&project.workspace_root, command)?;
    if invocation.kind == RustCargoCommandKind::NextestRun {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "`--no-run` builds ahead for `cargo test`; cargo nextest builds for itself in each run"
                .into(),
        ));
    }
    if !rust_cargo_execution_selection(&invocation)?.run_libtests {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "`--no-run` with `--doc` builds nothing ahead: rustdoc builds each doctest when it runs"
                .into(),
        ));
    }
    let build_started = Instant::now();
    let artifacts = build_test_artifacts(project, &invocation)?.artifacts;
    let build_ms = build_started.elapsed().as_secs_f64() * 1000.0;
    let mut project = project.clone();
    exclude_uncompiled_sources(&mut project, diagnostics)?;
    Ok(BuiltRustTests {
        manifest: project.manifest,
        artifact_files: artifacts
            .into_iter()
            .map(|artifact| artifact.executable)
            .collect(),
        build_ms,
    })
}

// The previous run is only a scheduling hint. A missing file, old schema
// or unknown test must never change selection, reporting or time limits.
fn previous_times(root: &Path) -> Option<BTreeMap<(String, String), u64>> {
    let inventory = crate::run_store::discover_runs(root).ok()?;
    let run = inventory
        .runs
        .iter()
        .find(|run| run.metadata.test_exit_code == Some(0))?;
    Some(
        crate::source_manifest::read_test_times(run)?
            .into_iter()
            .filter_map(|time| Some(((time.file, time.name), time.duration_ms?)))
            .collect(),
    )
}

// Longest first gives a late, expensive case a chance to overlap the
// smaller cases. Stable ties and unknown tests keep their initial order.
// The original ordinal still names the result, even after an interruption.
fn schedule(tasks: &mut [ProcessTask], workers: usize, root: &Path) {
    if workers > 1
        && tasks.len() > workers
        && let Some(times) = previous_times(root)
    {
        tasks.sort_by_cached_key(|task| {
            let name = format!("{}::{}", task.artifact.source, task.test);
            std::cmp::Reverse(
                times
                    .get(&(task.artifact.source.clone(), name))
                    .copied()
                    .unwrap_or_default(),
            )
        });
    }
}

/// `rust_workers`: the stand-in for `wrangler` the test processes find
/// first, when the workspace has a Rust Worker a test may start.
pub fn run_prepared_rust_tests(
    project: &PreparedRustProject,
    command: &[String],
    run_id: &str,
    generated_at: &str,
    rust_workers: Option<&crate::rust_worker::CargoTestWorkers>,
    runner_environment: &[(String, String)],
    diagnostics: &mut dyn Write,
) -> Result<RustFrontendRun, RustTestRunnerError> {
    let mut events = AttemptEvents::default();
    let mut run = run_project_tests(
        &mut project.clone(),
        command,
        &crate::rust_run::DirectRustRunRequest {
            root: project.workspace_root.clone(),
            command: command.to_vec(),
            run_id: run_id.to_owned(),
            started_at: generated_at.to_owned(),
        },
        rust_workers,
        runner_environment,
        CaseOptions {
            interval: crate::process_supervision::SupervisionOptions::default().diagnostic_interval,
            timeout: None,
            publish_on_cancel: false,
        },
        diagnostics,
        &mut events,
    )?;
    for raw in &mut run.request.raw_results {
        let references = events.take(raw);
        expand_events(&mut raw.runtime[0], &raw.phases, references);
    }
    Ok(run)
}

pub(crate) struct CaseOptions {
    pub interval: Duration,
    pub timeout: Option<Duration>,
    pub publish_on_cancel: bool,
}

enum Activity {
    Started(usize, Instant),
    Finished(usize, std::io::Result<(Output, bool)>, Duration),
}

// Receive on the caller's thread, where the diagnostics writer lives. A
// steady stream of short tests must not postpone the next progress line.
fn progress(
    activity: std::sync::mpsc::Receiver<Activity>,
    tasks: &[ProcessTask],
    options: &CaseOptions,
    diagnostics: &mut dyn Write,
) -> Result<Vec<ProcessOutcome>, RustTestRunnerError> {
    use std::sync::mpsc::RecvTimeoutError;
    let mut running = BTreeMap::<usize, Instant>::new();
    let mut outcomes = Vec::with_capacity(tasks.len());
    let mut last = Instant::now();
    let name = |index: usize| format!("{}::{}", tasks[index].artifact.source, tasks[index].test);
    loop {
        if last.elapsed() >= options.interval {
            let active = running
                .iter()
                .map(|(&index, started)| {
                    format!(
                        "{} ({})",
                        name(index),
                        crate::process_supervision::format_duration(started.elapsed().as_millis())
                    )
                })
                .collect::<Vec<_>>();
            let _ = writeln!(
                diagnostics,
                "[supercov] libtest {}/{} done, running {}",
                outcomes.len(),
                tasks.len(),
                active.join(", ")
            );
            last = Instant::now();
        }
        match activity.recv_timeout(options.interval.saturating_sub(last.elapsed())) {
            Ok(Activity::Started(index, started)) => {
                running.insert(index, started);
            }
            Ok(Activity::Finished(index, result, duration)) => {
                running.remove(&index);
                let (output, timed_out) =
                    result.map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
                if timed_out {
                    let ms = options
                        .timeout
                        .expect("only a configured limit expires")
                        .as_millis();
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] {} timed out after SUPERCOV_TEST_TIMEOUT_MS={ms}, continuing with the remaining tests",
                        name(index)
                    );
                }
                outcomes.push(ProcessOutcome {
                    task: tasks[index].clone(),
                    exit: if timed_out {
                        1
                    } else {
                        output.status.code().unwrap_or(1)
                    },
                    output,
                    duration_ms: duration.as_millis() as u64,
                });
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(outcomes),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

// Keep the build's manifest in the project, before cfg settlement. Only
// the run's manifest has its gates settled: two selections of one build
// can exercise different configurations of the same crate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_project_tests(
    project: &mut PreparedRustProject,
    command: &[String],
    request: &crate::rust_run::DirectRustRunRequest,
    rust_workers: Option<&crate::rust_worker::CargoTestWorkers>,
    runner_environment: &[(String, String)],
    options: CaseOptions,
    diagnostics: &mut dyn Write,
    events: &mut AttemptEvents,
) -> Result<RustFrontendRun, RustTestRunnerError> {
    let run_id = request.run_id.as_str();
    let generated_at = request.started_at.as_str();
    let invocation = cargo_invocation(&project.workspace_root, command)?;
    let selection = rust_cargo_execution_selection(&invocation)?;
    let build_started = Instant::now();
    // `cargo test --doc` alone builds nothing here: Cargo refuses `--no-run`
    // with `--doc`, and the doctest phase below builds what it runs.
    // nextest builds for itself; Cargo builds the libtest artifacts here.
    // Asked to run without capture, each test does, and what it writes is
    // shown as it writes it: a test that starts a server and prints while it
    // waits is seen waiting.
    let uncaptured = invocation
        .runner_arguments
        .iter()
        .any(|argument| matches!(argument.as_str(), "--nocapture" | "--no-capture"));
    let builds = selection.run_libtests && invocation.kind == RustCargoCommandKind::CargoTest;
    let build = || -> Result<(RememberedTests, bool), RustTestRunnerError> {
        let (libdir, built) = crate::threads::both(
            || rustc_target_libdir(project, &invocation),
            || build_test_artifacts(project, &invocation),
        );
        let built = built?;
        let tests = RememberedTests {
            target_libdir: libdir?,
            artifacts: built.artifacts,
        };
        Ok((tests, built.fresh))
    };
    // Cargo takes tens of milliseconds to find that nothing is to be built,
    // longer than many a suite. Where the last run of this very copy found
    // that, the tests start while Cargo looks again; should it build after
    // all, they run again from what it built. What they write as they run
    // would be shown twice, and a Worker is not started for nothing.
    let remembered = (builds && !uncaptured && rust_workers.is_none())
        .then(|| RememberedTests::read(project))
        .flatten();
    let early = remembered.is_some();
    let mut tests = match remembered {
        Some(tests) => tests,
        None if builds => {
            let (tests, fresh) = build()?;
            tests.keep(project, fresh);
            tests
        }
        None => RememberedTests {
            target_libdir: PathBuf::new(),
            artifacts: Vec::new(),
        },
    };
    let build_ms = build_started.elapsed().as_secs_f64() * 1000.0;
    // A signal that reaches the runner alone must not leave the test
    // processes running: on 2026-09-07 an orphaned tokio test spun on two
    // cores for an hour. The guard covers every child spawned below.
    let _signal_guard = crate::child_signal_guard::ChildSignalGuard::install();
    let evidence_root = project
        .workspace_root
        .join(".supercov/rust-evidence")
        .join(run_id);
    // fault-site: rust-test-runner.evidence-root
    fs::create_dir_all(&evidence_root)
        .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    let mut results = Vec::new();
    let mut overall_exit = 0;
    let execution_started = Instant::now();
    if invocation.kind == RustCargoCommandKind::NextestRun {
        // nextest builds, schedules and retries on its own; this program is
        // its target runner and records every attempt it launches.
        let outcome = crate::rust_owned_nextest::run_nextest(
            project,
            &invocation,
            &evidence_root.join("nextest"),
            run_id,
            rust_workers,
            diagnostics,
            events,
        )?;
        let unmeasured_workers = note_unrun_workers(
            project,
            &outcome.built_crates,
            outcome.remote_workers,
            &outcome.started_workers,
        );
        let artifact_count = outcome.artifact_files.len();
        exclude_uncompiled_sources(project, diagnostics)?;
        let manifest = settle_cfg_gates(project, &evidence_root, diagnostics)?;
        let measured = &project.manifest;
        let mut outcome = outcome;
        drop_settled_alternatives(&mut outcome.results, events, measured, &manifest);
        report_unmeasured_workers(&unmeasured_workers, diagnostics);
        let run = RustFrontendRun {
            declaration: FrontendRunDeclaration {
                protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
                frontend_id: "rust".into(),
                frontend_version: "rust-owned-v1".into(),
                language: "rust".into(),
                structural_source: StructuralSource::OwnedProbes,
                runners: vec![rust_runner_declaration("nextest")],
                structural_limitations: structural_limitations(&manifest),
            },
            request: CoverageReportRequest {
                run_id: run_id.into(),
                manifest,
                raw_results: outcome.results,
                generated_at: generated_at.into(),
                coverage_model: Some(rust_coverage_model()),
                integrity: None,
                test_exit_code: ExitCodeInput::Present(Some(outcome.exit_code)),
            },
            exit_code: outcome.exit_code,
            artifacts: artifact_count,
            artifact_files: outcome.artifact_files,
            build_ms,
            execution_ms: execution_started.elapsed().as_secs_f64() * 1000.0,
        };
        return Ok(run);
    }
    // The user's libtest filters, validated against the discovery contract.
    // This was computed and never used: every artifact was listed bare, and
    // Supercov ran tests plain Cargo had been told to skip. It is read here,
    // after the nextest branch: a nextest command carries no libtest
    // selection to reconstruct, and nextest applies the user's filters itself.
    let custom_args = custom_arguments(&invocation);
    let libtest_selection =
        if !tests.artifacts.is_empty() && tests.artifacts.iter().all(|target| target.custom) {
            RustLibtestSelection {
                list_arguments: Vec::new(),
                test_threads: None,
            }
        } else {
            rust_libtest_selection(&invocation)?
        };
    // An ignored test the user asked for with `--ignored` is listed, and must
    // then run: `--exact name` alone would report it ignored again.
    let coloured_results = libtest_colours(&invocation);
    let ignored_mode = libtest_selection
        .list_arguments
        .iter()
        .filter(|argument| {
            matches!(
                argument.as_str(),
                "--ignored" | "--include-ignored" | "--exclude-should-panic"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    // Through the target runner the user configured, when there is one.
    let launcher =
        ArtifactLauncher::for_invocation(project, &invocation, &evidence_root.join("hooks"))?
            .with_environment(runner_environment);
    if let Some(browser) = launcher.unmeasured_browser() {
        let _ = writeln!(
            diagnostics,
            "[supercov] wasm tests run in {browser} are not measured: Supercov reads a browser's wasm through Chrome only (`wasm-pack test --chrome`)"
        );
    }
    let requested = libtest_selection.test_threads;
    let run_cases = |tests: &RememberedTests, diagnostics: &mut dyn Write| {
        let RememberedTests {
            target_libdir,
            artifacts,
        } = tests;
        let mut tasks = Vec::new();
        // Each binary's tests, and how many it has where none were asked for.
        let listed = crate::threads::parallel_map_up_to(
            artifacts,
            libtest_parallelism(requested),
            |artifact| {
                if artifact.custom {
                    return Ok((vec![artifact.name.clone()], None));
                }
                let list = |arguments: &[String]| {
                    list_tests(
                        &launcher,
                        &artifact.executable,
                        arguments,
                        &dynamic_library_environment(target_libdir, &artifact.executable),
                    )
                };
                let tests = list(&libtest_selection.list_arguments)?;
                let all = if tests.is_empty() {
                    Some(list(&["--include-ignored".to_owned()])?.len())
                } else {
                    None
                };
                Ok::<_, RustTestRunnerError>((tests, all))
            },
        );
        let mut unasked = Vec::new();
        for ((artifact_index, artifact), listed) in artifacts.iter().enumerate().zip(listed) {
            let (tests, all) = listed?;
            if let Some(all) = all {
                unasked.push((artifact_index, all));
            }
            preflight_rust_test_contexts(tests.clone())
                .map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
            for (test_index, test) in tests.into_iter().enumerate() {
                let directory = evidence_root.join(format!("{artifact_index:04}-{test_index:08}"));
                // fault-site: rust-test-runner.test-evidence-directory
                fs::create_dir(&directory)
                    .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
                tasks.push(ProcessTask {
                    ordinal: tasks.len(),
                    artifact_index,
                    test_index,
                    artifact: artifact.clone(),
                    test,
                    directory,
                });
            }
        }
        // Each child runs just one test. Apply libtest's concurrency setting
        // here, where the independent test processes are actually scheduled.
        let workers = libtest_parallelism(requested).min(tasks.len());
        schedule(&mut tasks, workers, &request.root);
        let thread_argument = requested.map(|threads| format!("--test-threads={threads}"));
        let next = AtomicUsize::new(0);
        if options.publish_on_cancel {
            crate::child_signal_guard::allow_cancellation();
        }
        // A nextest run has returned above: this is `cargo test`. Its doctests
        // run beside the libtest cases rather than after them: each case, either
        // kind, is a process of its own writing its own evidence directory, so
        // attribution does not depend on what else runs. Past the run's deadline
        // they are not started.
        let start_doctests = selection.run_doctests && !crate::child_signal_guard::stopping_cases();
        let (outcomes, doctests) = std::thread::scope(|scope| {
            let doctests = start_doctests.then(|| {
                crate::threads::spawn_scoped(scope, || {
                    // What the doctests say is written after the libtest reports,
                    // where `cargo test` prints it.
                    let mut written = Vec::new();
                    let mut exit = 0;
                    let results = crate::rust_owned_doctests::run_doctests(
                        project,
                        &invocation,
                        &selection,
                        &evidence_root.join("doctests"),
                        run_id,
                        &mut written,
                        &mut exit,
                    );
                    (results, written, exit)
                })
            });
            let (send, receive) = std::sync::mpsc::channel();
            let launch = |send: std::sync::mpsc::Sender<Activity>| {
                loop {
                    // Past the run's deadline no other test is started.
                    if crate::child_signal_guard::stopping_cases() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(task) = tasks.get(index) else { break };
                    let run = |command: &mut Command| {
                        // Each libtest process starts its own scratch-file counters at
                        // zero. Keep simultaneous native cases from deleting one
                        // another's files, including files used by their children.
                        // Integration tests can start the same Worker from different
                        // packages. They must see the same locks before rebuilding
                        // a bundle that another test's wrangler is watching.
                        let worker_suite =
                            rust_workers.is_some() && task.artifact.kind == "integration";
                        let _scratch = (workers > 1 && launcher.runner.is_none() && !worker_suite)
                            .then(|| test_scratch_directory(command))
                            .transpose()?;
                        if task.artifact.custom {
                            command.args(&custom_args);
                        } else {
                            command
                                .args(["--exact", &task.test])
                                .args(&thread_argument)
                                .args(&ignored_mode)
                                .args(coloured_results.then_some("--color=always"));
                            if uncaptured {
                                command.arg("--nocapture");
                            }
                        }
                        crate::child_signal_guard::test_output(
                            command,
                            (uncaptured && !task.artifact.custom).then_some(shown_without_capture),
                            options.timeout,
                        )
                    };
                    let started = Instant::now();
                    let _ = send.send(Activity::Started(index, started));
                    let result = run(launcher
                        .command(&task.artifact.executable, Some(&task.directory))
                        // No --nocapture unless asked: libtest's in-memory capture is what
                        // plain `cargo test` gives users, and it re-emits a
                        // failing test's output, which `.output()` still
                        // receives. Streaming instead turns every print in a
                        // hot loop into an unbuffered stderr syscall: bytes'
                        // advance_bytes_mut_remaining_capacity prints per
                        // iteration, and --nocapture alone cost 6.9s of its
                        // 14.4s (baseline 8.0s streamed vs 1.0s captured).
                        .current_dir(&task.artifact.package_directory)
                        .envs(instrumented_stack_environment())
                        .env(crate::rust_runtime::RUN_ID_ENV, run_id)
                        .envs(dynamic_library_environment(
                            target_libdir,
                            &task.artifact.executable,
                        ))
                        .envs(crate::rust_runtime::evidence_environment(
                            &project.probes.token,
                            &task.directory,
                        ))
                        .envs(
                            rust_workers
                                .iter()
                                .flat_map(|workers| workers.environment()),
                        ));
                    let _ = send.send(Activity::Finished(index, result, started.elapsed()));
                }
            };
            let launchers = (0..workers)
                .map(|_| {
                    let sender = send.clone();
                    crate::threads::spawn_scoped(scope, move || launch(sender))
                })
                .collect::<Vec<_>>();
            drop(send);
            let outcomes = progress(receive, &tasks, &options, diagnostics);
            launchers
                .into_iter()
                .for_each(|launcher| launcher.join().unwrap_or_else(crate::threads::rethrow));
            let doctests = doctests.map(|phase| phase.join().expect("the doctest phase panicked"));
            (outcomes, doctests)
        });
        crate::child_signal_guard::finish_cases();
        Ok::<_, RustTestRunnerError>((outcomes?, doctests, unasked))
    };
    let cases = if early {
        let (built, cases) = crate::threads::both(build, || run_cases(&tests, diagnostics));
        let (built, fresh) = built?;
        if fresh && built == tests {
            cases
        } else {
            tests = built;
            tests.keep(project, false);
            // fault-site: rust-test-runner.discard-early-evidence
            fs::remove_dir_all(&evidence_root)
                .and_then(|()| fs::create_dir_all(&evidence_root))
                .map_err(io_error)?;
            run_cases(&tests, diagnostics)
        }
    } else {
        run_cases(&tests, diagnostics)
    };
    let (mut outcomes, doctests, unasked) = cases?;
    let artifacts = &tests.artifacts;
    outcomes.sort_by_key(|outcome| outcome.task.ordinal);
    // What each test's Worker ran, as region files of its own evidence; and
    // the crates `wrangler dev` built for them, whose files count though the
    // run's own build never compiled them.
    let mut built_crates = BTreeSet::new();
    let mut remote = false;
    let mut started = Vec::new();
    if rust_workers.is_some() {
        outcomes
            .iter()
            .try_for_each(|outcome| -> Result<(), RustTestRunnerError> {
                remote |= crate::rust_worker::started_remote(&outcome.task.directory);
                started.extend(crate::rust_worker::started_worker_configs(
                    &outcome.task.directory,
                ));
                built_crates.extend(
                    crate::rust_worker::materialize_worker_windows(
                        &outcome.task.directory,
                        &project.probes.token,
                    )
                    .map_err(RustTestRunnerError::Io)?,
                );
                Ok(())
            })?;
    }
    let unmeasured_workers = note_unrun_workers(project, &built_crates, remote, &started);
    // What `cargo test` prints for each binary: every test, the failures
    // together, one result.
    // Cargo's `-q` drops its own line for the binary and asks libtest for
    // its terse form; libtest's own `-q` is the terse form alone.
    let unannounced = cargo_quiet(&invocation);
    let terse = unannounced || libtest_quiet(&invocation);
    let coloured = cargo_colours(&invocation);
    let announced = |artifact: &TestArtifact, report: String| {
        (
            (artifact.kind == "integration", artifact.name.clone()),
            crate::rust_libtest_report::Announced {
                heading: (!unannounced).then(|| {
                    running_line(
                        &project.workspace_root,
                        &project.target_directory,
                        artifact,
                        coloured,
                    )
                }),
                report,
            },
        )
    };
    // In Cargo's order: unit tests, then each integration test by name.
    let mut reports = Vec::new();
    for binary in
        outcomes.chunk_by(|left, right| left.task.artifact_index == right.task.artifact_index)
    {
        let artifact = &binary[0].task.artifact;
        if artifact.custom {
            let output = &binary[0].output;
            let report = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            reports.push(announced(artifact, report));
            continue;
        }
        let texts = binary
            .iter()
            .map(|outcome| {
                (
                    String::from_utf8_lossy(&outcome.output.stdout),
                    String::from_utf8_lossy(&outcome.output.stderr),
                )
            })
            .collect::<Vec<_>>();
        let cases = binary
            .iter()
            .zip(&texts)
            .map(
                |(outcome, (stdout, stderr))| crate::rust_libtest_report::CaseOutput {
                    name: &outcome.task.test,
                    exit: outcome.exit,
                    stdout,
                    stderr,
                },
            )
            .collect::<Vec<_>>();
        reports.push(announced(
            artifact,
            crate::rust_libtest_report::libtest_report(&cases, terse),
        ));
    }
    for (index, all) in unasked {
        reports.push(announced(
            &artifacts[index],
            crate::rust_libtest_report::unasked_report(all),
        ));
    }
    reports.sort_by(|(left, _), (right, _)| left.cmp(right));
    let reports = reports
        .into_iter()
        .map(|(_, report)| report)
        .collect::<Vec<_>>();
    // A cancelling supervisor can close the pipes as it sends the signal.
    // Publishing the partial run must not depend on printing its report.
    if crate::child_signal_guard::cancelled().is_none() {
        crate::rust_libtest_report::write_reports(diagnostics, &reports)
            .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    }
    // Each completed process has its own directory. Read them together,
    // consuming the results (including errors) in libtest order. Assign
    // attempt ids from the original tasks, even for an interrupted run.
    let observations = {
        let snapshot = snapshot_reader(project);
        crate::threads::parallel_map(&outcomes, |outcome| {
            let task = &outcome.task;
            let attempt_id = format!("{run_id}:{:04}:{:08}", task.artifact_index, task.test_index);
            let evidence = snapshot(&task.directory, &attempt_id);
            (attempt_id, evidence)
        })
    };
    for (outcome, (attempt_id, evidence)) in outcomes.into_iter().zip(observations) {
        let ProcessTask {
            artifact_index,
            artifact,
            test,
            ..
        } = outcome.task;
        // Target names are not workspace-unique: two packages may both
        // expose `lib` or the same integration-test target. Source path +
        // libtest name is stable and unique within the frozen workspace.
        let test_id = format!("{}::{test}", artifact.source);
        let worker_id = format!("artifact-{artifact_index:04}");
        let output = outcome.output;
        let duration_ms = outcome.duration_ms;
        let exit = outcome.exit;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let skipped = !artifact.custom && libtest_skipped(exit, &stdout);
        if exit != 0 {
            overall_exit = exit;
        }
        let (evidence, references) = evidence?;
        let raw = RawTestResult {
            duration_ms: Some(duration_ms),
            span: None,
            test_id: Some(test_id.clone()),
            scope: Some(ExecutionScope {
                version: 1,
                run_id: run_id.into(),
                worker_id,
                test_id: test_id.clone(),
                test_key: format!("{}::{test}", artifact.source),
                retry: 0,
                attempt_id,
            }),
            test: test_id,
            test_file: Some(artifact.source.clone()),
            title: Some(test),
            retry: Some(0),
            status: Some(
                if exit != 0 {
                    "failed"
                } else if skipped {
                    "skipped"
                } else {
                    "passed"
                }
                .into(),
            ),
            expected_status: Some("passed".into()),
            flaky: false,
            provenance: TestProvenance {
                runner: if artifact.custom {
                    "rust-custom"
                } else {
                    "rust-libtest"
                }
                .into(),
                kind: artifact.kind,
                project: Some(artifact.name),
                source: "supercov-owned-process-per-test".into(),
                tags: Vec::new(),
            },
            role: "test".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: evidence.phases,
            runtime: vec![evidence.snapshot],
            browser: Vec::new(),
            server: Vec::new(),
        };
        events.keep(&raw, references);
        results.push(raw);
    }
    let doctest_results = match doctests {
        Some((results, written, exit)) => {
            diagnostics
                .write_all(&written)
                .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
            match results {
                Ok(results) => {
                    if exit != 0 {
                        overall_exit = exit;
                    }
                    results
                }
                // Stopped by the run's deadline or a cancellation, the
                // doctests that had not all finished are not the run's: the
                // libtest cases that reported are.
                Err(_) if crate::child_signal_guard::stopping_cases() => Vec::new(),
                Err(error) => return Err(error),
            }
        }
        None => Vec::new(),
    };
    exclude_uncompiled_sources(project, diagnostics)?;
    // Only observed runners may be declared. A run with no tests at all keeps
    // the libtest declaration, as it always has.
    let manifest = settle_cfg_gates(project, &evidence_root, diagnostics)?;
    let measured = &project.manifest;
    let ran_custom = results
        .iter()
        .any(|test| test.provenance.runner == "rust-custom");
    let ran_libtests = results
        .iter()
        .any(|test| test.provenance.runner == "rust-libtest");
    let ran_doctests = !doctest_results.is_empty();
    for (raw, references) in doctest_results {
        events.keep(&raw, references);
        results.push(raw);
    }
    drop_settled_alternatives(&mut results, events, measured, &manifest);
    let mut runners = Vec::new();
    if ran_custom {
        runners.push(rust_runner_declaration("rust-custom"));
    }
    if ran_libtests || !(ran_custom || ran_doctests) {
        runners.push(rust_runner_declaration("rust-libtest"));
    }
    if ran_doctests {
        runners.push(rust_runner_declaration("rustdoc"));
    }
    let structural_limitations = structural_limitations(&manifest);
    report_unmeasured_workers(&unmeasured_workers, diagnostics);
    let run = RustFrontendRun {
        declaration: FrontendRunDeclaration {
            protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
            frontend_id: "rust".into(),
            frontend_version: "rust-owned-v1".into(),
            language: "rust".into(),
            structural_source: StructuralSource::OwnedProbes,
            runners,
            structural_limitations,
        },
        request: CoverageReportRequest {
            run_id: run_id.into(),
            manifest,
            raw_results: results,
            generated_at: generated_at.into(),
            coverage_model: Some(rust_coverage_model()),
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(overall_exit)),
        },
        exit_code: overall_exit,
        artifacts: artifacts.len(),
        artifact_files: artifacts
            .iter()
            .map(|artifact| artifact.executable.clone())
            .collect(),
        build_ms,
        execution_ms: execution_started.elapsed().as_secs_f64() * 1000.0,
    };
    Ok(run)
}

impl ArtifactLauncher {
    /// `command`, with variables for the test itself: a WASI runtime gives
    /// its module only the variables named to it (`--env`), any other
    /// launch passes the process's on.
    pub(crate) fn command_with_guest_environment(
        &self,
        executable: &Path,
        variables: &[(&str, String)],
    ) -> Command {
        match &self.runner {
            Some(runner) if is_wasi_runtime(&runner.program) => {
                let mut command = Command::new(&runner.program);
                command.args(&runner.arguments);
                command.args(
                    variables
                        .iter()
                        .map(|(name, value)| format!("--env={name}={value}")),
                );
                command.arg(executable);
                command.envs(self.environment.iter().map(|(name, value)| (name, value)));
                command
            }
            _ => {
                let mut command = self.command(executable, None);
                command.envs(variables.iter().map(|(name, value)| (*name, value)));
                // A browser's page reads no variable: the driver proxy
                // switches its modules' mutant on.
                if let Some(browser) = &self.browser {
                    let mutant = variables
                        .iter()
                        .find(|(name, _)| *name == "SUPERCOV_ACTIVE_MUTANT")
                        .map(|(_, value)| value.as_str());
                    command.env(
                        "CHROMEDRIVER_REMOTE",
                        browser.remote_url_for(&std::env::temp_dir(), mutant),
                    );
                }
                command
            }
        }
    }
}

/// Whether a `cargo test` option takes a value (`Some(true)`), takes none
/// (`Some(false)`), or is no `cargo test` option.
pub(crate) fn cargo_option_value(argument: &str) -> Option<bool> {
    cargo_option_takes_value(argument)
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_a_target_that_opts_out_uses_its_own_harness() {
        use super::*;
        let manifest = r#"
[lib]
harness = false
[[test]]
name = "web"
harness = false
[[test]]
name = "unit"
harness = true
[[example]]
name = "example"
harness = false
[[bench]]
name = "bench"
harness = false
[[bin]]
name = "bin"
harness = false
"#
        .parse()
        .unwrap();
        for (kind, name) in [
            ("test", "web"),
            ("example", "example"),
            ("bench", "bench"),
            ("bin", "bin"),
            ("rlib", "web"),
        ] {
            assert!(custom_harness(&manifest, kind, name));
        }
        assert!(!custom_harness(&manifest, "test", "unit"));
        assert!(!custom_harness(&manifest, "test", "absent"));
        // A single table is not a list of test targets.
        let malformed = "[test]\nname = 'web'\nharness = false".parse().unwrap();
        assert!(!custom_harness(&malformed, "test", "web"));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Cargo.toml");
        assert!(target_manifest(&path).is_err());
        std::fs::write(&path, "[invalid").unwrap();
        assert!(
            target_manifest(&path)
                .unwrap_err()
                .to_string()
                .contains("Cargo.toml")
        );
    }

    #[test]
    fn native_event_runs_unpack_to_the_same_record_across_threads() {
        use super::*;
        let raw: RawTestResult = serde_json::from_value(serde_json::json!({
            "test":"case", "phases":[
                {"id":"a","kind":"test","operation":"a","startedAtMs":1},
                {"id":"b","kind":"test","operation":"b","startedAtMs":2}
            ], "runtime":[{
                "hits":["first","last"],
                "decisions":[{"id":"d","vectors":[{"values":[true,null,false],"outcome":true}]}]
            }]
        }))
        .unwrap();
        let event = |phase, sequence, reference| EventRef {
            phase,
            sequence,
            reference,
        };
        let observed = [
            event(1, 2, 0),
            event(1, 3, -1),
            event(0, 1, 1),
            event(1, 4, 0),
        ];
        let ids = ["first", "last", "d"];
        let packer = crate::result_ids::Packer::new(&ids, &[]);
        let packed = rust_archive_result(&raw, &observed, Some(&packer));
        let held = crate::result_ids::Ids::read(&serde_json::to_vec(&ids).unwrap()).unwrap();
        let bytes = held.unpack(&packed).unwrap();
        assert_eq!(bytes, rust_archive_result(&raw, &observed, None));
        let read: RawTestResult = serde_json::from_slice(&bytes).unwrap();
        let mut expected = raw.clone();
        expand_events(&mut expected.runtime[0], &raw.phases, observed.to_vec());
        assert_eq!(read, expected);
    }

    #[test]
    fn rust_event_sequences_round_trip_across_threads_and_long_decisions() {
        use super::*;
        let vector = serde_json::json!({"values":[true,null,false],"outcome":true});
        let mut raw: RawTestResult = serde_json::from_value(serde_json::json!({
            "test":"case", "runtime":[{
                "hits":["last","first"], "decisions":[
                    {"id":"d","vectors":[vector,vector]},
                    {"id":"unobserved","vectors":[]},
                    {"id":"e","vectors":[vector]}
                ],
                "events":[
                    {"type":"hit","id":"first","timestampMs":7,"phaseId":"b","environment":"server"},
                    {"type":"decision","id":"e","vector":vector,"timestampMs":3,"phaseId":"a","environment":"server"},
                    {"type":"hit","id":"last","timestampMs":8,"phaseId":"b","environment":"server"}
                ],
                "comparisons":[{"id":"cmp","outcomes":["lt"]}]
            }]
        })).unwrap();
        let verify = |raw: &RawTestResult, compact| {
            let bytes = rust_archive_result(raw, &[], None);
            // With the ids an archive holds once, it reads back the same.
            let ids = ["d", "e", "first", "last"];
            let packer = crate::result_ids::Packer::new(&ids, &[]);
            let packed = rust_archive_result(raw, &[], Some(&packer));
            let held = serde_json::to_vec(&ids).unwrap();
            let held = crate::result_ids::Ids::read(&held).unwrap();
            assert_ne!(packed, bytes);
            assert_eq!(
                String::from_utf8(held.unpack(&packed).unwrap()).unwrap(),
                String::from_utf8_lossy(&bytes)
            );
            assert_eq!(
                String::from_utf8_lossy(&bytes).contains("eventRuns"),
                compact
            );
            assert_eq!(
                serde_json::from_slice::<RawTestResult>(&bytes).unwrap(),
                *raw
            );
        };
        verify(&raw, true);
        raw.runtime[0].events[0].phase_id = None;
        verify(&raw, true);

        // These shapes can be supplied by callers constructing a run.
        // Fall back to the full record whenever a reference would lose data.
        let fallback = |change: fn(&mut RuntimeSnapshot)| {
            let mut other = raw.clone();
            change(&mut other.runtime[0]);
            verify(&other, false);
        };
        fallback(|s| s.phase_id = Some("setup".into()));
        fallback(|s| {
            s.logicals.push(crate::coverage_report::LogicalSnapshot {
                id: "l".into(),
                vectors: vec![],
            })
        });
        fallback(|s| s.events[0].environment = "browser".into());
        fallback(|s| s.events[0].id = "elsewhere".into());
        fallback(|s| s.events[1].id = "unknown".into());
        fallback(|s| {
            s.events[0].timestamp_ms = i64::MAX;
            s.events[1].timestamp_ms = i64::MIN;
        });
        raw.runtime[0].decisions[0].vectors[0]
            .values
            .resize(30, None);
        verify(&raw, true);
        raw.runtime[0].decisions[0].vectors[0].values.push(None);
        verify(&raw, false);
    }

    #[test]
    fn each_test_runner_error_says_what_failed() {
        use super::RustTestRunnerError as E;
        let messages = [
            E::UnsupportedCommand("cargo bench is not a test command".into()),
            E::Launch("no cargo".into()),
            E::CargoFailed("exit 101".into()),
            E::CargoJson("eof".into()),
            E::UnsafeArtifact("../t".into()),
            E::ListFailed("exit 1".into()),
            E::Probe("header".into()),
            E::Context("collision".into()),
            E::UnknownProbe("o".into()),
            E::InvalidVector {
                id: "d".into(),
                expected: 2,
                actual: 3,
            },
            E::from(serde_json::from_str::<u8>("x").unwrap_err()),
            E::Io("disk full".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "cargo bench is not a test command",
                "could not launch Rust test process: no cargo",
                "Cargo test build failed: exit 101",
                "invalid Cargo JSON output: eof",
                "Cargo emitted an unsafe test artifact: ../t",
                "could not enumerate Rust tests: exit 1",
                "invalid Rust probe evidence: header",
                "invalid Rust test context: collision",
                "Rust runtime emitted an unknown obligation: o",
                "Rust decision d emitted vector width 3; expected 2",
                "could not encode Rust evidence: expected value at line 1 column 1",
                "disk full",
            ]
        );
    }

    /// `--color` decides when given, in either spelling; otherwise Cargo
    /// follows CLICOLOR_FORCE, NO_COLOR and CLICOLOR, and both colour a
    /// terminal whose TERM is set and not `dumb`.
    #[test]
    fn colours_follow_the_flag_the_environment_and_the_terminal() {
        use super::{cargo_colour_choice, colour_flag, shows_colours};
        let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            colour_flag(&words("test --color=never")).as_deref(),
            Some("never")
        );
        assert_eq!(
            colour_flag(&words("test --color always")).as_deref(),
            Some("always")
        );
        assert_eq!(colour_flag(&words("test --color")), None);
        assert_eq!(colour_flag(&words("test")), None);
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        for (asked, pairs, terminal, coloured) in [
            (Some("always"), &[][..], false, true),
            (Some("never"), &[("CLICOLOR_FORCE", "1")][..], true, false),
            (None, &[("CLICOLOR_FORCE", "1")][..], false, true),
            (
                None,
                &[("CLICOLOR_FORCE", "0"), ("TERM", "xterm")][..],
                true,
                true,
            ),
            (
                None,
                &[("NO_COLOR", "1"), ("TERM", "xterm")][..],
                true,
                false,
            ),
            (None, &[("NO_COLOR", ""), ("TERM", "xterm")][..], true, true),
            (
                None,
                &[("CLICOLOR", "0"), ("TERM", "xterm")][..],
                true,
                false,
            ),
            (
                None,
                &[("CLICOLOR", "1"), ("TERM", "xterm")][..],
                true,
                true,
            ),
            (None, &[("TERM", "xterm")][..], false, false),
            (Some("auto"), &[("TERM", "dumb")][..], true, cfg!(windows)),
            (None, &[][..], true, cfg!(windows)),
            (None, &[("CARGO_TERM_COLOR", "always")][..], false, true),
            (
                Some("never"),
                &[("CARGO_TERM_COLOR", "always")][..],
                false,
                false,
            ),
            (
                None,
                &[("CARGO_TERM_COLOR", ""), ("TERM", "xterm")][..],
                true,
                true,
            ),
        ] {
            assert_eq!(
                cargo_colour_choice(asked, &env(pairs), terminal),
                coloured,
                "{asked:?} {pairs:?} {terminal}"
            );
        }
        assert!(!shows_colours(false, Some("xterm")));
        assert_eq!(shows_colours(true, Some("")), cfg!(windows));
        assert!(shows_colours(true, Some("xterm-256color")));
        let libtest = |choice: &str| {
            super::libtest_colours(
                &super::cargo_invocation(
                    &std::env::temp_dir(),
                    &words(&format!("cargo test -- --color {choice}")),
                )
                .unwrap(),
            )
        };
        assert!(libtest("always"));
        assert!(!libtest("never"));
    }

    #[test]
    fn node_takes_a_hook_by_a_file_url_with_its_bytes_encoded() {
        assert_eq!(
            file_url(Path::new("/tmp/a b/#hook.mjs")),
            "file:///tmp/a%20b/%23hook.mjs"
        );
        assert_eq!(file_url(Path::new("/srv/hook.mjs")), "file:///srv/hook.mjs");
        assert_eq!(file_url(Path::new("")), "file:///");
    }

    #[test]
    fn a_wasi_runtime_is_known_by_its_name() {
        assert!(is_wasi_runtime(Path::new("wasmtime")));
        assert!(is_wasi_runtime(Path::new("/opt/homebrew/bin/wasmtime")));
        assert!(is_wasi_runtime(Path::new("wasmer")));
        assert!(!is_wasi_runtime(Path::new("wasm-bindgen-test-runner")));
        assert!(!is_wasi_runtime(Path::new("qemu-aarch64")));
    }

    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::{
        coverage_report::{ArchiveReportRequest, analyze_coverage_archive},
        evidence_archive::write_archive,
        frontend_protocol::validate_frontend_report_request,
        rust_project::prepare_rust_project,
    };

    /// `cargo +toolchain test` builds with that toolchain, so the rustdoc
    /// that compiles its doctests and the dynamic libraries its tests load
    /// must come from it too.
    #[cfg(unix)]
    #[test]
    fn the_toolchain_is_the_one_the_command_selects() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-toolchain-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // A custom toolchain whose rustc reports a sysroot of its own.
        fs::create_dir_all(root.join("toolchain/bin")).unwrap();
        fs::write(
            root.join("toolchain/bin/rustc.draft"),
            "#!/bin/sh\necho /custom-toolchain-sysroot\n",
        )
        .unwrap();
        let copied = Command::new("cp")
            .arg(root.join("toolchain/bin/rustc.draft"))
            .arg(root.join("toolchain/bin/rustc"))
            .status()
            .unwrap();
        assert!(copied.success());
        fs::set_permissions(
            root.join("toolchain/bin/rustc"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::create_dir_all(root.join("workspace")).unwrap();
        let project = PreparedRustProject::empty(root.join("workspace"));
        let invocation = |command: &[&str]| {
            cargo_invocation(
                &project.workspace_root,
                &command
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        // rustup takes a toolchain's directory after `+` as well as its name.
        let selector = format!("+{}", root.join("toolchain").display());
        assert_eq!(
            rustc_sysroot(
                &project,
                &invocation(&["cargo", &selector, "test", "--doc"])
            )
            .unwrap(),
            PathBuf::from("/custom-toolchain-sysroot")
        );
        let default = rustc_sysroot(&project, &invocation(&["cargo", "test", "--doc"])).unwrap();
        assert!(
            default.join("bin/rustdoc").is_file(),
            "{}",
            default.display()
        );
        // A toolchain whose rustc cannot answer stops the run.
        script(&root.join("broken/bin/rustc"), "#!/bin/sh\nexit 3\n");
        let selector = format!("+{}", root.join("broken").display());
        let error = rustc_target_libdir(&project, &invocation(&["cargo", &selector, "test"]))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("rustc --print target-libdir exited with exit status: 3"),
            "{error}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// What a backtrace reads is all the debug information a build is given,
    /// unless its environment, configuration or manifest says how much there
    /// is, or none of them can be read.
    #[test]
    fn a_build_holds_no_more_debug_information_than_a_backtrace_reads() {
        let root = scratch("debug-information");
        let project = PreparedRustProject::empty(root.clone());
        use crate::rust_cargo_configuration as configuration;
        let plan = |says_debug| configuration::RustCargoRunnerPlan {
            compiler: configuration::RustCargoCompilerCommandPlan {
                rustc: configuration::RustCargoRunnerProgram::SearchPath {
                    value: "rustc".into(),
                },
                rustc_wrapper: None,
                rustc_workspace_wrapper: None,
            },
            targets: Vec::new(),
            rustflags: None,
            says_debug,
        };
        let given = |says_debug: Option<bool>| {
            environment_for_plan(&project, says_debug.map(plan).as_ref())
                .into_iter()
                .find(|(name, _)| name == "CARGO_PROFILE_DEV_DEBUG")
                .map(|(_, value)| value)
        };
        let package = "[package]\nname = 'w'\n";
        for (manifest, limited) in [
            ("", true),
            ("[profile]\n", true),
            ("[profile.dev]\nopt-level = 1\n", true),
            ("[profile.dev.package.w]\ndebug = true\n", true),
            ("[profile.release]\ndebug = true\n", true),
            ("[profile.dev]\ndebug = true\n", false),
            ("[profile.test]\ndebug = 0\n", false),
            ("[profile.dev", false),
        ] {
            fs::write(root.join("Cargo.toml"), format!("{package}{manifest}")).unwrap();
            let expected = limited.then(|| "1".to_owned());
            assert_eq!(given(Some(false)), expected, "{manifest}");
            assert_eq!(given(Some(true)), None, "{manifest}");
            assert_eq!(given(None), None, "{manifest}");
        }
        fs::remove_file(root.join("Cargo.toml")).unwrap();
        assert_eq!(given(Some(false)), None);
        fs::remove_dir_all(root).unwrap();
    }

    /// A directory of its own under the system temporary directory.
    fn scratch(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "supercov-{label}-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// An executable script, copied into place by another process so that
    /// no descriptor to it is open here while a test thread forks.
    #[cfg(unix)]
    fn script(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let draft = path.with_extension("draft");
        fs::write(&draft, text).unwrap();
        assert!(
            Command::new("cp")
                .arg(&draft)
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_listing_that_fails_says_how_with_whatever_the_binary_wrote() {
        let root = scratch("failed-listing");
        let launcher = ArtifactLauncher::default();
        let listed = |name: &str, body: &str| {
            let binary = root.join(name);
            script(&binary, &format!("#!/bin/sh\n{body}\n"));
            list_tests(&launcher, &binary, &[], &[])
                .unwrap_err()
                .to_string()
        };
        assert!(
            listed("stderr", "echo 'cannot start' >&2; echo ignored; exit 2")
                .ends_with("when asked to --list: cannot start"),
        );
        assert!(
            listed("stdout", "echo 'half a listing'; exit 2")
                .ends_with("when asked to --list: no stderr; stdout was half a listing"),
        );
        assert!(
            listed("silent", "kill -9 $$")
                .ends_with("when asked to --list: no output on either stream")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_wasm_runner_names_the_browser_it_cannot_read() {
        let launcher = || ArtifactLauncher {
            wasm_bindgen_runner: true,
            ..ArtifactLauncher::default()
        };
        let unmeasured = |environment: &[(&str, &str)]| {
            launcher()
                .with_environment(
                    &environment
                        .iter()
                        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                        .collect::<Vec<_>>(),
                )
                .unmeasured_browser()
                .map(str::to_owned)
        };
        assert_eq!(
            unmeasured(&[("GECKODRIVER", "/opt/geckodriver")]),
            Some("geckodriver".into())
        );
        // A remote driver runs its tests where Supercov cannot read them,
        // Chrome's as much as any other's.
        assert_eq!(
            unmeasured(&[("CHROMEDRIVER_REMOTE", "http://grid:4444")]),
            Some("a remote chromedriver".into())
        );
        // Tests that run in Node use no browser.
        assert_eq!(
            unmeasured(&[
                ("GECKODRIVER", "/opt/geckodriver"),
                ("WASM_BINDGEN_TEST_ONLY_NODE", "1")
            ]),
            None
        );
        // The same, said in Supercov's own environment rather than the
        // runner's.
        let ambient = |variables: &[(&str, &str)]| {
            let variables = variables
                .iter()
                .map(|(key, value)| ((*key).to_owned(), OsString::from(value)))
                .collect::<BTreeMap<_, _>>();
            launcher()
                .with_environment_from(&[], &|name| variables.get(name).cloned())
                .unmeasured_browser()
                .map(str::to_owned)
        };
        assert_eq!(
            ambient(&[("GECKODRIVER", "/opt/geckodriver")]),
            Some("geckodriver".into())
        );
        // No driver anywhere is no browser; a Chrome driver that cannot
        // start is named with why.
        assert_eq!(ambient(&[]), None);
        assert!(
            ambient(&[("CHROMEDRIVER", "/nonexistent/chromedriver")])
                .is_some_and(|browser| browser.starts_with("Chrome (")),
        );
        assert_eq!(
            ambient(&[
                ("GECKODRIVER", "/opt/geckodriver"),
                ("WASM_BINDGEN_TEST_ONLY_NODE", "1")
            ]),
            None
        );
    }

    /// The user's own stack size and library path are kept: a size they
    /// chose is not overridden, and their path follows Supercov's.
    #[test]
    fn the_user_s_stack_size_and_library_path_are_kept() {
        assert_eq!(stack_environment(true), []);
        assert_eq!(stack_environment(false), [("RUST_MIN_STACK", "16777216")]);
        let user = std::env::join_paths(["/user/a", "/user/b"]).unwrap();
        let environment =
            library_path_environment(Path::new("/lib"), Path::new("/fixture"), Some(user));
        assert_eq!(
            std::env::split_paths(&environment[0].1).collect::<Vec<_>>(),
            ["/", "/lib", "/user/a", "/user/b"].map(PathBuf::from)
        );
        let environment = library_path_environment(Path::new("/lib"), Path::new("/fixture"), None);
        assert_eq!(
            std::env::split_paths(&environment[0].1).collect::<Vec<_>>(),
            ["/", "/lib"].map(PathBuf::from)
        );
        // A directory the variable cannot hold leaves the loader as it was.
        #[cfg(unix)]
        assert_eq!(
            library_path_environment(Path::new("/a:b"), Path::new("/fixture"), None),
            []
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_configured_runner_launches_native_tests_but_not_one_of_several_targets() {
        let root = scratch("artifact-launcher");
        let host = String::from_utf8(Command::new("rustc").arg("-vV").output().unwrap().stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
            .unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            format!("[target.{host}]\nrunner = ['emulator', '--fast']\n"),
        )
        .unwrap();
        let project = PreparedRustProject::empty(root.clone());
        let invocation = |command: &[&str]| {
            cargo_invocation(
                &root,
                &command
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let launcher =
            ArtifactLauncher::for_invocation(&project, &invocation(&["cargo", "test"]), &root)
                .unwrap();
        let command = launcher.command(Path::new("/target/debug/deps/fixture"), None);
        assert_eq!(command.get_program(), "emulator");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--fast", "/target/debug/deps/fixture"]
        );
        // A native target's tests load no wasm hook.
        assert!(!command.get_envs().any(|(name, _)| name == "NODE_OPTIONS"));
        let error = ArtifactLauncher::for_invocation(
            &project,
            &invocation(&[
                "cargo",
                "test",
                &format!("--target={host}"),
                "--target=wasm32-unknown-unknown",
            ]),
            &root,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("several targets, one of them with a target runner"),
            "{error}"
        );
        // Several targets, none with a runner: each test binary runs itself.
        fs::remove_file(root.join(".cargo/config.toml")).unwrap();
        let launcher = ArtifactLauncher::for_invocation(
            &project,
            &invocation(&[
                "cargo",
                "test",
                &format!("--target={host}"),
                "--target=wasm32-unknown-unknown",
            ]),
            &root,
        )
        .unwrap();
        let command = launcher.command(Path::new("/target/debug/deps/fixture"), None);
        assert_eq!(command.get_program(), "/target/debug/deps/fixture");
        fs::remove_dir_all(root).unwrap();
    }

    /// A run whose wasm tests a browser other than Chrome would run says
    /// they go unmeasured, before it runs anything.
    #[cfg(unix)]
    #[test]
    fn a_run_names_the_browser_whose_wasm_it_cannot_read() {
        let root = scratch("wasm-unmeasured-browser");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn one() -> u8 {\n    1\n}\n").unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[target.wasm32-unknown-unknown]\nrunner = 'wasm-bindgen-test-runner'\n",
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        let mut diagnostics = Vec::new();
        // Whatever becomes of the doctests, which need wasm's standard library.
        let _ = run_prepared_rust_tests(
            &project,
            &["cargo", "test", "--doc", "--target=wasm32-unknown-unknown"].map(String::from),
            "rust-fixture-browser",
            "2026-08-26T00:00:00.000Z",
            None,
            &[("GECKODRIVER".into(), "/opt/geckodriver".into())],
            &mut diagnostics,
        );
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains("[supercov] wasm tests run in geckodriver are not measured"),
            "{diagnostics}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// A wasm test's runner loads Supercov's hook after the user's own
    /// `NODE_OPTIONS`.
    #[cfg(unix)]
    #[test]
    fn a_wasm_runner_loads_the_hook_after_the_user_s_node_options() {
        let root = scratch("wasm-node-options");
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[target.wasm32-unknown-unknown]\nrunner = 'wasm-bindgen-test-runner'\n",
        )
        .unwrap();
        let project = PreparedRustProject::empty(root.clone());
        let invocation = cargo_invocation(
            &root,
            &["cargo", "test", "--target=wasm32-unknown-unknown"].map(String::from),
        )
        .unwrap();
        let hooks = root.join("hooks");
        let launcher = ArtifactLauncher::for_invocation_with(
            &project,
            &invocation,
            &hooks,
            Some("--max-old-space-size=64".into()),
        )
        .unwrap();
        let command = launcher.command(Path::new("/target/fixture.wasm"), None);
        assert_eq!(command.get_program(), "wasm-bindgen-test-runner");
        let options = command
            .get_envs()
            .find(|(name, _)| *name == "NODE_OPTIONS")
            .and_then(|(_, value)| value)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            options,
            format!(
                "--max-old-space-size=64 --import={}",
                file_url(&hooks.join("rust-wasm-node.mjs"))
            )
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn code_no_build_compiled_leaves_the_denominator_and_unanswered_code_is_named() {
        let mut probes = crate::rust_instrumenter::RustProbeLayout::default();
        let source = (0..6)
            .map(|index| {
                format!("#[cfg(feature = \"f{index}\")]\npub fn f{index}() -> i32 {{ {index} }}\n")
            })
            .collect::<String>();
        let mut manifest = crate::rust_instrumenter::instrument_rust_file_numbered(
            "src/lib.rs",
            &source,
            "crate::__supercov_runtime_v1",
            false,
            None,
            &mut probes,
        )
        .unwrap()
        .manifest;
        assert_eq!(probes.cfgs.len(), 6, "{:?}", probes.cfgs);
        let first = probes.cfgs[0].line;
        let past_last = probes.cfgs[5].end_line + 1;
        // A boundary inside a gate left out goes with it; one beside it, or
        // in another file, stays.
        let limitation = |file: &str, line: usize| serde_json::json!({"id": format!("{file}:{line}"), "file": file, "line": line});
        manifest.limitations = vec![
            limitation("src/lib.rs", first),
            limitation("src/lib.rs", past_last),
            limitation("src/other.rs", first),
        ];
        // The fifth gate's code is the first's again, as a gate nested in
        // another would be: nobody answered for it, but it is gone anyway.
        probes.cfgs[4].obligations = probes.cfgs[0].obligations.clone();
        let mut diagnostics = Vec::new();
        let settled =
            settle_cfg_gates_with(&manifest, &probes, &[1, 1, 1, 1, 0, 0], &mut diagnostics)
                .unwrap();
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains("4 item(s) behind a #[cfg] no build compiled are outside the denominator: src/lib.rs:1 cfg(feature = \"f0\"), src/lib.rs:3 cfg(feature = \"f1\"), src/lib.rs:5 cfg(feature = \"f2\"), ..."),
            "{diagnostics}"
        );
        assert!(
            diagnostics.contains("1 item(s) behind a #[cfg] are counted though no test ran code of their crate to show whether it was built: src/lib.rs:11 cfg(feature = \"f5\")"),
            "{diagnostics}"
        );
        assert_eq!(
            settled
                .limitations
                .iter()
                .map(|limitation| limitation["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                format!("src/lib.rs:{past_last}"),
                format!("src/other.rs:{first}")
            ]
        );
        assert!(
            settled
                .points
                .iter()
                .all(|point| !probes.cfgs[0].obligations.contains(&point.id))
        );
    }

    /// A writer that takes nothing, as a closed standard error.
    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("closed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_gate_left_out_takes_its_decisions_and_a_closed_writer_is_an_error() {
        let mut probes = crate::rust_instrumenter::RustProbeLayout::default();
        let source = concat!(
            "#[cfg(feature = \"f\")]\n",
            "pub fn f(a: bool, b: bool) -> i32 { if a && b { 1 } else { 2 } }\n",
            "#[cfg(feature = \"g\")]\n",
            "pub fn g(a: bool, b: bool) -> i32 { if a || b { 1 } else { 2 } }\n",
        );
        let mut manifest = crate::rust_instrumenter::instrument_rust_file_numbered(
            "src/lib.rs",
            source,
            "crate::__supercov_runtime_v1",
            false,
            None,
            &mut probes,
        )
        .unwrap()
        .manifest;
        assert_eq!(probes.cfgs.len(), 2, "{:?}", probes.cfgs);
        manifest.unmeasured = manifest
            .points
            .iter()
            .map(|point| point.id.clone())
            .collect();
        let (decisions, branches) = (manifest.decisions.len(), manifest.branches.len());
        assert!(decisions >= 2 && branches >= 4, "{decisions} {branches}");
        // The first gate was left out of every build, the second built.
        let settled = settle_cfg_gates_with(&manifest, &probes, &[1, 2], &mut Vec::new()).unwrap();
        let kept = |file_line: &dyn Fn(usize) -> bool| {
            settled
                .decisions
                .iter()
                .all(|decision| file_line(decision.line))
                && settled.branches.iter().all(|branch| file_line(branch.line))
        };
        assert!(settled.decisions.len() < decisions);
        assert!(settled.branches.len() < branches);
        assert!(settled.unmeasured.len() < manifest.unmeasured.len());
        assert!(kept(&|line| line >= probes.cfgs[1].line));
        for gates in [[1, 2], [0, 2]] {
            let error = settle_cfg_gates_with(&manifest, &probes, &gates, &mut Closed).unwrap_err();
            assert!(matches!(error, RustTestRunnerError::Io(_)), "{error}");
        }
        let declined = BTreeSet::from(["a.rs".to_owned()]);
        assert!(matches!(
            report_declined(&declined, &mut Closed),
            Err(RustTestRunnerError::Io(_))
        ));
        let workers = [("a.rs".to_owned(), "no test started it".to_owned())];
        report_unmeasured_workers(&workers, &mut Closed);
    }

    #[test]
    fn a_reused_build_keeps_its_scope_without_reading_depinfo_again() {
        let root = scratch("cached-scope");
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target/fixture.d"), "fixture: src/lib.rs\n").unwrap();
        let mut project = PreparedRustProject::empty(root.clone());
        project.source_files = vec!["src/lib.rs".into(), "src/gated.rs".into()];
        project.manifest.unmeasured.push("gated".into());
        let compiled =
            || crate::rust_project::compiled_sources_for_build(&root, &root.join("target"), None);
        crate::fault::during(
            "fs.read_dir#rust-project.collect-depinfo-files.read-dir",
            || {
                exclude_uncompiled_sources(&mut project, &mut Vec::new()).unwrap();
                assert_eq!(project.manifest.unmeasured, ["gated"]);
                // The first read is still ours to fail.
                assert!(compiled().is_none());
            },
        );
        assert!(compiled().unwrap().contains("src/lib.rs"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn files_the_build_did_not_read_are_declined_only_on_this_builds_depinfo() {
        let root = scratch("declined-sources");
        fs::create_dir_all(root.join("target/debug/deps")).unwrap();
        fs::write(
            root.join("target/debug/deps/fixture.d"),
            "target/debug/deps/fixture: src/lib.rs src/kept.rs\n",
        )
        .unwrap();
        let mut project = PreparedRustProject::empty(root.clone());
        project.source_files = ["src/gone.rs", "src/kept.rs", "src/lib.rs", "src/worker.rs"]
            .map(String::from)
            .to_vec();
        project.crate_roots = vec!["src/lib.rs".into()];
        project.manifest.scope = Some(serde_json::json!({"entries": [
            {"file": "src/gone.rs", "status": "included"},
            {"file": "src/lib.rs", "status": "included"},
            "not an entry",
        ]}));
        // A boundary in a file left out goes with it; one with no file stays.
        project.manifest.limitations = vec![
            serde_json::json!({"id": "gone", "file": "src/gone.rs"}),
            serde_json::json!({"id": "kept", "file": "src/lib.rs"}),
            serde_json::json!({"id": "anywhere"}),
        ];
        // A Worker's crate that `wrangler dev` built counts.
        let also = BTreeSet::from(["src/worker.rs".to_owned()]);
        let mut measured = project.clone();
        let declined = decline_uncompiled_sources(&mut measured, &also);
        let manifest = measured.manifest;
        assert_eq!(declined, BTreeSet::from(["src/gone.rs".to_owned()]));
        assert_eq!(
            manifest
                .limitations
                .iter()
                .map(|limitation| limitation["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["kept", "anywhere"]
        );
        let entries = manifest.scope.unwrap()["entries"].clone();
        assert_eq!(entries[0]["status"], "excluded");
        assert_eq!(entries[1]["status"], "included");
        // Without a scope there is nothing to mark.
        project.manifest.scope = None;
        assert_eq!(
            decline_uncompiled_sources(&mut project.clone(), &also),
            declined
        );
        // Depinfo that names no crate root of this project is another
        // build's.
        project.crate_roots = vec!["src/main.rs".into()];
        assert!(decline_uncompiled_sources(&mut project, &also).is_empty());
        let mut diagnostics = Vec::new();
        report_declined(
            &["a.rs", "b.rs", "c.rs", "d.rs"].map(String::from).into(),
            &mut diagnostics,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(diagnostics).unwrap(),
            "[supercov] 4 source file(s) this build did not compile are outside the denominator: a.rs, b.rs, c.rs, ...\n"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_files_of_a_worker_no_test_started_are_not_measured_and_say_why() {
        let mut project = PreparedRustProject::empty(std::env::temp_dir());
        project.source_files = vec!["plane/src/lib.rs".into(), "runners/src/lib.rs".into()];
        project.probes.crates = BTreeMap::from([
            ("plane".to_owned(), vec!["plane/src/lib.rs".to_owned()]),
            // A file the source roots left out is no file of the run.
            (
                "runners".to_owned(),
                vec![
                    "runners/src/lib.rs".to_owned(),
                    "runners/src/outside.rs".to_owned(),
                ],
            ),
            ("host".to_owned(), vec!["host/src/lib.rs".to_owned()]),
        ]);
        project.probes.workers = BTreeSet::from(["plane".to_owned(), "runners".to_owned()]);
        let empty = project.clone();
        let mut unmeasured = Vec::new();
        for _ in 0..2 {
            unmeasured = note_unrun_workers(
                &mut project,
                &BTreeSet::from(["plane".to_owned()]),
                false,
                &[],
            );
        }
        // One note on the Worker no test ran, for the whole file, however
        // often it is noted; the one that ran has none.
        let notes = project
            .manifest
            .limitations
            .iter()
            .filter(|limitation| limitation["wholeFile"] == true)
            .collect::<Vec<_>>();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["id"], "rust-worker-not-run#runners/src/lib.rs");
        let reason = notes[0]["reason"].as_str().unwrap();
        assert!(reason.contains("no test of this run did"), "{reason}");
        assert_eq!(
            unmeasured,
            [("runners/src/lib.rs".to_owned(), reason.to_owned())]
        );
        let mut said = Vec::new();
        report_unmeasured_workers(&unmeasured, &mut said);
        assert_eq!(
            String::from_utf8(said).unwrap(),
            format!(
                "[supercov] not measured: 1 Rust Worker file(s), runners/src/lib.rs. {reason}.\n"
            )
        );
        let mut said = Vec::new();
        report_unmeasured_workers(&[], &mut said);
        assert!(said.is_empty());
        // Every Worker ran: nothing changes.
        let mut ran = empty.clone();
        assert!(
            note_unrun_workers(
                &mut ran,
                &BTreeSet::from(["plane".to_owned(), "runners".to_owned()]),
                false,
                &[],
            )
            .is_empty()
        );
        assert_eq!(ran, empty);
        // A later run on the same build says its own: the first run's note
        // on a Worker gives way to this one's, or to none where it ran.
        let mut reused = project.clone();
        note_unrun_workers(
            &mut reused,
            &BTreeSet::from(["plane".to_owned()]),
            true,
            &[],
        );
        let notes = reused
            .manifest
            .limitations
            .iter()
            .filter(|limitation| limitation["wholeFile"] == true)
            .collect::<Vec<_>>();
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0]["reason"]
                .as_str()
                .unwrap()
                .contains("wrangler dev --remote"),
            "{notes:?}"
        );
        note_unrun_workers(
            &mut reused,
            &BTreeSet::from(["plane".to_owned(), "runners".to_owned()]),
            false,
            &[],
        );
        assert_eq!(reused, empty);
        // Tests that did start `wrangler dev` are named, once each, with why
        // a configuration was not measured.
        let mut started = empty;
        let configs = [
            "`wrangler dev -c tests/w.toml`".to_owned(),
            "`wrangler dev -c tests/other.toml`, not measured because it names no `main`"
                .to_owned(),
            "`wrangler dev -c tests/w.toml`".to_owned(),
        ];
        let said = note_unrun_workers(&mut started, &BTreeSet::new(), false, &configs);
        assert_eq!(said.len(), 2);
        let reason = &said[0].1;
        assert!(
            reason.contains(
                "the tests started `wrangler dev -c tests/other.toml`, not measured because it names no `main`; `wrangler dev -c tests/w.toml`, and none loaded"
            ),
            "{reason}"
        );
        assert!(
            reason.contains("build the Worker in the measured command"),
            "{reason}"
        );
    }

    /// Without capture, a test's own lines are shown and libtest's frame of
    /// each one-test process is not.
    #[test]
    fn a_test_without_capture_shows_its_lines_and_not_each_frame() {
        for frame in [
            "\n",
            "running 1 test\n",
            "running 2 tests\n",
            "test result: ok. 1 passed\n",
        ] {
            assert!(!shown_without_capture(frame.as_bytes()), "{frame}");
        }
        for line in ["test a ... ok\n", "hello\n", "running late\n", "running"] {
            assert!(shown_without_capture(line.as_bytes()), "{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_test_artifact_must_be_a_file_cargo_built_in_the_target_directory() {
        let root = scratch("unsafe-artifacts");
        fs::create_dir_all(root.join("target/debug/deps/a-directory")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        let project = PreparedRustProject::empty(root.clone());
        // Cargo, as far as its build's messages go: `messages` is printed.
        script(
            &root.join("cargo"),
            &format!("#!/bin/sh\ncat '{}'\n", root.join("messages").display()),
        );
        let built = |executable: &Path, test: bool| {
            fs::write(
                root.join("messages"),
                serde_json::json!({
                    "reason": "compiler-artifact",
                    "target": {"name": "fixture", "kind": ["lib"], "src_path": root.join("src/lib.rs")},
                    "profile": {"test": test},
                    "executable": executable,
                })
                .to_string(),
            )
            .unwrap();
            build_test_artifacts(
                &project,
                &cargo_invocation(
                    &root,
                    &[root.join("cargo").display().to_string(), "test".into()],
                )
                .unwrap(),
            )
            .map(|built| built.artifacts.len())
            .map_err(|error| error.to_string())
        };
        let outside = fs::canonicalize("/bin/sh").unwrap();
        assert!(
            built(&outside, true)
                .unwrap_err()
                .contains(&outside.display().to_string())
        );
        let directory = root.join("target/debug/deps/a-directory");
        assert!(
            built(&directory, true)
                .unwrap_err()
                .contains(&directory.display().to_string())
        );
        // A build that made no test binary has nothing to run.
        assert!(
            built(&outside, false)
                .unwrap_err()
                .contains("Cargo emitted no libtest artifacts")
        );
        let read = |messages: &str| {
            fs::write(root.join("messages"), messages).unwrap();
            build_test_artifacts(
                &project,
                &cargo_invocation(
                    &root,
                    &[root.join("cargo").display().to_string(), "test".into()],
                )
                .unwrap(),
            )
            .map(|built| built.artifacts.len())
            .map_err(|error| error.to_string())
        };
        // A line that is no JSON is no message of Cargo's.
        assert!(read("not json\n").unwrap_err().contains("expected"));
        // A test target with no executable built nothing to run.
        let unbuilt = serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"name": "fixture", "kind": ["lib"], "src_path": root.join("src/lib.rs")},
            "profile": {"test": true},
        });
        assert!(
            read(&format!("{unbuilt}\n"))
                .unwrap_err()
                .contains("Cargo emitted no libtest artifacts")
        );
        // A test binary built from a source outside the workspace is refused.
        let binary = root.join("target/debug/deps/fixture");
        fs::write(&binary, "").unwrap();
        let foreign = serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"name": "fixture", "kind": ["test"], "src_path": "/bin/sh"},
            "profile": {"test": true},
            "executable": binary,
        });
        assert!(
            read(&format!("{foreign}\n"))
                .unwrap_err()
                .contains(&outside.display().to_string())
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn small_paths_and_words_are_read_as_their_tools_read_them() {
        // A Windows path is a file URL from its drive.
        assert_eq!(
            file_url(Path::new("C:\\hooks\\a b.mjs")),
            "file:///C:/hooks/a%20b.mjs"
        );
        // A source is a path below the workspace and nothing else.
        let root = Path::new("/work");
        assert!(relative_source(root, Path::new("/work")).is_err());
        assert!(relative_source(root, Path::new("/work/src/../../etc")).is_err());
        assert_eq!(
            relative_source(root, Path::new("/work/src/lib.rs")).unwrap(),
            "src/lib.rs"
        );
        // A trailing space ends no word.
        assert_eq!(shell_words("cargo test ").unwrap(), ["cargo", "test"]);
        // An executable that is the root, or sits in it, has fewer
        // directories to search.
        let library_path = |executable: &str| {
            let environment = dynamic_library_environment(Path::new("/lib"), Path::new(executable));
            std::env::split_paths(&environment[0].1)
                .take(3)
                .collect::<Vec<_>>()
        };
        assert_eq!(library_path("/")[0], PathBuf::from("/lib"));
        assert_eq!(
            library_path("/fixture")[..2],
            [PathBuf::from("/"), PathBuf::from("/lib")]
        );
        // `-vv` is nextest's verbosity; `-vx` is no option it knows.
        let unknown = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::NextestRun,
            arguments: ["nextest", "run", "-vx"].map(String::from).to_vec(),
            runner_arguments: Vec::new(),
        };
        assert!(
            nextest_list_invocation(&unknown)
                .unwrap_err()
                .to_string()
                .contains("does not recognize option -vx")
        );
    }

    #[test]
    fn a_test_binary_is_announced_as_cargo_announces_it() {
        // The source from its package, the binary from where Cargo would
        // have built it, and neither with the prefix Windows puts on a path
        // it has resolved.
        let artifact = |package: &str, source: &str, kind: &str| TestArtifact {
            executable: PathBuf::from(
                "/work/copy/.supercov/cache/rust-target/debug/deps/shop-0123456789abcdef",
            ),
            name: "shop".into(),
            custom: false,
            kind: kind.into(),
            source: source.into(),
            package_directory: PathBuf::from(package),
        };
        let line = |artifact: &TestArtifact| {
            running_line(
                Path::new("/work/copy"),
                Path::new("/work/copy/.supercov/cache/rust-target"),
                artifact,
                false,
            )
            .replace('\\', "/")
        };
        assert_eq!(
            line(&artifact("/work/copy", "src/lib.rs", "unit")),
            "     Running unittests src/lib.rs (target/debug/deps/shop-0123456789abcdef)"
        );
        assert_eq!(
            line(&artifact(
                "/work/copy/crates/shop",
                "crates/shop/tests/outside.rs",
                "integration"
            )),
            "     Running tests/outside.rs (target/debug/deps/shop-0123456789abcdef)"
        );
        // Cargo's per-unit build directory: the package and its hash are one
        // component, printed with `/` between them whatever the separator.
        for (text, separator, printed) in [
            (
                "target\\debug\\build\\shop\\f036352577a492b6\\out\\outside-0123456789abcdef",
                '\\',
                "target\\debug\\build\\shop/f036352577a492b6\\out\\outside-0123456789abcdef",
            ),
            (
                "C:\\work\\target\\debug\\build\\shop\\f036352577a492b6\\out\\x.exe",
                '\\',
                "C:\\work\\target\\debug\\build\\shop/f036352577a492b6\\out\\x.exe",
            ),
            (
                "/work/target/debug/build/shop/f036352577a492b6/out/x",
                '/',
                "/work/target/debug/build/shop/f036352577a492b6/out/x",
            ),
            // The old layout, and names that are no unit's hash.
            (
                "target\\debug\\deps\\shop-0123456789abcdef",
                '\\',
                "target\\debug\\deps\\shop-0123456789abcdef",
            ),
            (
                "target\\debug\\build\\shop\\notahash\\out",
                '\\',
                "target\\debug\\build\\shop\\notahash\\out",
            ),
            (
                "target\\debug\\build\\shop\\sixteen-letters!\\out",
                '\\',
                "target\\debug\\build\\shop\\sixteen-letters!\\out",
            ),
            ("shop", '\\', "shop"),
        ] {
            assert_eq!(cargo_path(text, separator), printed);
        }
        // As Windows gives them: the package resolved, the workspace not.
        let windows = running_line(
            Path::new("C:\\work\\copy"),
            Path::new("C:\\work\\copy\\target"),
            &artifact(
                "\\\\?\\C:\\work\\copy\\crates\\shop",
                "crates/shop/src/lib.rs",
                "unit",
            ),
            false,
        )
        .replace('\\', "/");
        assert!(
            windows.starts_with("     Running unittests src/lib.rs ("),
            "{windows}"
        );
        assert!(
            running_line(
                Path::new("/work/copy"),
                Path::new("/work/copy/.supercov/cache/rust-target"),
                &artifact("/work/copy", "src/lib.rs", "unit"),
                true,
            )
            .starts_with("\u{1b}[1m\u{1b}[92m     Running\u{1b}[0m unittests ")
        );
    }

    /// `npm test -- adds` runs the script with `adds` after it: the filter
    /// reaches Cargo, so only the tests it names run.
    #[test]
    fn a_filter_given_to_a_package_script_reaches_cargo() {
        let root = std::env::temp_dir().join(format!(
            "supercov-npm-cargo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{ "scripts": { "test": "cargo test --lib" } }"#,
        )
        .unwrap();
        let invocation = cargo_invocation(
            &root,
            &["npm".into(), "test".into(), "--".into(), "adds".into()],
        )
        .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(invocation.kind, RustCargoCommandKind::CargoTest);
        assert_eq!(invocation.arguments, ["test", "--lib", "adds"]);
    }

    #[test]
    fn cargo_and_libtest_selection_is_preserved_without_presentation_guessing() {
        let root = Path::new(".");
        let invocation = cargo_invocation(
            root,
            &[
                "cargo".into(),
                "test".into(),
                "-p".into(),
                "fixture".into(),
                "authored".into(),
                "--".into(),
                "generated".into(),
                "--skip".into(),
                "slow".into(),
                "--include-ignored".into(),
            ],
        )
        .unwrap();
        assert_eq!(invocation.arguments, ["test", "-p", "fixture", "authored"]);
        assert_eq!(
            invocation.runner_arguments,
            ["generated", "--skip", "slow", "--include-ignored"]
        );
        let selection = rust_libtest_selection(&invocation).unwrap();
        assert_eq!(
            selection.list_arguments,
            [
                "authored",
                "generated",
                "--skip",
                "slow",
                "--include-ignored"
            ]
        );
    }

    #[test]
    fn direct_cargo_argv_preserves_toml_quotes_inside_config_values() {
        let config = "target.host.runner=[\"runner with spaces\",\"--fixed\"]";
        let invocation = cargo_invocation(
            Path::new("."),
            &[
                "cargo".into(),
                "test".into(),
                "--config".into(),
                config.into(),
            ],
        )
        .unwrap();
        assert_eq!(invocation.arguments, ["test", "--config", config]);
    }

    #[test]
    fn nextest_run_is_detected_without_reclassifying_its_filters_or_retries() {
        let invocation = cargo_invocation(
            Path::new("."),
            &[
                "cargo".into(),
                "+1.95.0".into(),
                "nextest".into(),
                "run".into(),
                "--retries".into(),
                "2".into(),
                "-E".into(),
                "test(/flaky/)".into(),
                "--".into(),
                "--nocapture".into(),
            ],
        )
        .unwrap();
        assert_eq!(invocation.kind, RustCargoCommandKind::NextestRun);
        assert_eq!(
            invocation.arguments,
            [
                "+1.95.0",
                "nextest",
                "run",
                "--retries",
                "2",
                "-E",
                "test(/flaky/)",
            ]
        );
        assert_eq!(invocation.runner_arguments, ["--nocapture"]);
        let execution = rust_cargo_execution_selection(&invocation).unwrap();
        assert!(execution.run_libtests);
        assert!(!execution.run_doctests);
        assert!(execution.doctest_arguments.is_empty());
        assert_eq!(
            nextest_list_invocation(&invocation).unwrap(),
            NextestListInvocation {
                metadata_arguments: ["+1.95.0", "metadata", "--format-version=1"]
                    .map(String::from)
                    .to_vec(),
                reuse_options: Some(
                    ["--retries", "2", "-E", "test(/flaky/)"]
                        .map(String::from)
                        .to_vec()
                ),
                arguments: vec![
                    "+1.95.0".into(),
                    "nextest".into(),
                    "list".into(),
                    "-E".into(),
                    "test(/flaky/)".into(),
                    "--message-format".into(),
                    "json".into(),
                ],
                runner_arguments: vec!["--nocapture".into()],
            }
        );
    }

    #[test]
    fn nextest_list_projection_preserves_selection_and_rejects_external_state() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::NextestRun,
            arguments: vec![
                "nextest".into(),
                "run".into(),
                "--package=fixture".into(),
                "--partition".into(),
                "hash:1/2".into(),
                "--test-threads=8".into(),
                "--failure-output".into(),
                "final".into(),
                "name".into(),
            ],
            runner_arguments: vec!["--exact".into(), "full::name".into()],
        };
        assert_eq!(
            nextest_list_invocation(&invocation).unwrap(),
            NextestListInvocation {
                metadata_arguments: ["metadata", "--format-version=1"]
                    .map(String::from)
                    .to_vec(),
                reuse_options: Some(
                    [
                        "--partition",
                        "hash:1/2",
                        "--test-threads=8",
                        "--failure-output",
                        "final",
                        "name"
                    ]
                    .map(String::from)
                    .to_vec()
                ),
                arguments: vec![
                    "nextest".into(),
                    "list".into(),
                    "--package=fixture".into(),
                    "--partition".into(),
                    "hash:1/2".into(),
                    "name".into(),
                    "--message-format".into(),
                    "json".into(),
                ],
                runner_arguments: vec!["--exact".into(), "full::name".into()],
            }
        );

        let mut rerun = invocation;
        rerun.arguments.extend(["--rerun".into(), "latest".into()]);
        assert!(
            nextest_list_invocation(&rerun)
                .unwrap_err()
                .to_string()
                .contains("cannot yet be assigned exact selected-test identity")
        );
    }

    #[test]
    fn nextest_list_keeps_attached_selection_values_and_drops_run_only_options() {
        let list = |arguments: &[&str]| {
            nextest_list_invocation(&CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::NextestRun,
                arguments: ["nextest", "run"]
                    .iter()
                    .chain(arguments)
                    .map(|argument| (*argument).to_owned())
                    .collect(),
                runner_arguments: Vec::new(),
            })
            .map(|listed| listed.arguments)
            .map_err(|error| error.to_string())
        };
        assert_eq!(
            list(&[
                "-pfoo",
                "-Ffeat",
                "-Eall()",
                "-Pci",
                "-Zflag",
                "-vv",
                "--timings=html",
                "-j4",
                "-j",
                "2",
                "--",
                "--exact",
                "x",
            ])
            .unwrap(),
            [
                "nextest",
                "list",
                "-pfoo",
                "-Ffeat",
                "-Eall()",
                "-Pci",
                "-Zflag",
                "-vv",
                "--timings=html",
                "--",
                "--exact",
                "x",
                "--message-format",
                "json",
            ]
        );
        for (arguments, refusal) in [
            (&["-p"][..], "nextest option -p has no value"),
            (
                &["--test-threads"][..],
                "nextest option --test-threads has no value",
            ),
            (&["--rerun"][..], "nextest option --rerun has no value"),
            (&["-"][..], "does not recognize option -"),
        ] {
            let error = list(arguments).unwrap_err();
            assert!(error.contains(refusal), "{arguments:?}: {error}");
        }
    }

    /// A package script's command split as `sh` runs it.
    #[test]
    fn a_script_command_splits_the_way_sh_splits_it() {
        let words = |text: &str| shell_words(text).unwrap();
        assert_eq!(
            words("cargo  test --workspace"),
            ["cargo", "test", "--workspace"]
        );
        assert_eq!(
            words(r#"cargo test --config 'target.x.runner="a b"' -- "two words""#),
            [
                "cargo",
                "test",
                "--config",
                r#"target.x.runner="a b""#,
                "--",
                "two words"
            ]
        );
        // An empty argument is an argument.
        assert_eq!(
            words(r#"cargo test -- '' """#),
            ["cargo", "test", "--", "", ""]
        );
        // In double quotes a backslash escapes only what `sh` lets it.
        assert_eq!(
            words(r#""C:\work\app" "say \"hi\" \$HOME""#),
            [r"C:\work\app", r#"say "hi" $HOME"#]
        );
        // Outside quotes it escapes anything; in single quotes nothing.
        assert_eq!(words(r"a\ b 'c\d'"), ["a b", r"c\d"]);
        assert_eq!(words("joined'' x\"\"y"), ["joined", "xy"]);
        assert_eq!(
            words("cargo test \\\n  --workspace \"a\\\nb\""),
            ["cargo", "test", "--workspace", "ab"]
        );
        for broken in [
            "cargo test 'open",
            "cargo test \"open",
            r"cargo test \",
            "cargo test \"open\\",
        ] {
            assert!(shell_words(broken).is_err(), "{broken}");
        }
        // Nothing is no words, and no arguments build as none.
        assert!(words("").is_empty());
        assert!(build_owned_arguments(Vec::new()).unwrap().is_empty());
    }

    /// Each nextest option is read for whether it takes the next word as
    /// its value: one written with `=` carries its own.
    #[test]
    fn each_nextest_option_says_whether_it_takes_a_value() {
        for (argument, run_only, shared) in [
            ("--retries", Some(true), None),
            ("--retries=2", Some(false), None),
            ("--fail-fast", Some(false), None),
            ("-j4", Some(false), None),
            ("--profile", None, Some(true)),
            ("--profile=ci", None, Some(false)),
            ("--no-pager", None, Some(false)),
            ("name", None, None),
        ] {
            assert_eq!(nextest_run_only_option(argument), run_only, "{argument}");
            assert_eq!(
                nextest_shared_option(argument).map(|(_, separate)| separate),
                shared,
                "{argument}"
            );
        }
        assert_eq!(nextest_unsupported_run_option("--no-run"), Some(false));
    }

    #[test]
    fn nextest_list_projection_keeps_short_options_with_attached_values() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::NextestRun,
            arguments: [
                "nextest",
                "run",
                "-pfixture",
                "-Ffast",
                "-Etest(=a)",
                "-Pci",
                "-Zbuild-std",
                "-vv",
                "name",
            ]
            .map(String::from)
            .to_vec(),
            runner_arguments: Vec::new(),
        };
        let listed = nextest_list_invocation(&invocation).unwrap();
        // Each option carries its own value, so the filter after them is
        // still read as the filter.
        assert_eq!(
            listed.arguments,
            [
                "nextest",
                "list",
                "-pfixture",
                "-Ffast",
                "-Etest(=a)",
                "-Pci",
                "-Zbuild-std",
                "-vv",
                "name",
                "--message-format",
                "json",
            ]
        );
    }

    #[test]
    fn nextest_list_projection_preserves_post_separator_libtest_selection() {
        let invocation = cargo_invocation(
            Path::new("."),
            &[
                "cargo".into(),
                "nextest".into(),
                "run".into(),
                "--timings".into(),
                "-vv".into(),
                "--".into(),
                "--include-ignored".into(),
                "--skip".into(),
                "slow".into(),
                "--exact".into(),
                "tests::selected".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            nextest_list_invocation(&invocation).unwrap(),
            NextestListInvocation {
                metadata_arguments: ["metadata", "--format-version=1"]
                    .map(String::from)
                    .to_vec(),
                reuse_options: None,
                arguments: vec![
                    "nextest".to_owned(),
                    "list".to_owned(),
                    "--timings".to_owned(),
                    "-vv".to_owned(),
                    "--message-format".to_owned(),
                    "json".to_owned(),
                ],
                runner_arguments: vec![
                    "--include-ignored".to_owned(),
                    "--skip".to_owned(),
                    "slow".to_owned(),
                    "--exact".to_owned(),
                    "tests::selected".to_owned(),
                ],
            }
        );
    }

    #[test]
    fn nextest_build_switches_are_consumed_once_and_filter_values_are_opaque() {
        let mut invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::NextestRun,
            arguments: [
                "nextest",
                "run",
                "-pfixture",
                "-Ffast",
                "--frozen",
                "--locked",
                "--offline",
                "--config",
                "net.offline=true",
                "--config=build.jobs=2",
                "--release",
                "--lib",
                "-Pci",
                "-Etest(real)",
                "--failure-output=final",
                "--filterset",
                "--config",
            ]
            .map(String::from)
            .to_vec(),
            runner_arguments: Vec::new(),
        };
        let list = nextest_list_invocation(&invocation).unwrap();
        assert_eq!(
            list.metadata_arguments,
            [
                "metadata",
                "--format-version=1",
                "--frozen",
                "--locked",
                "--offline",
                "--config",
                "net.offline=true",
                "--config=build.jobs=2"
            ]
        );
        assert_eq!(
            list.reuse_options.unwrap(),
            [
                "--config",
                "net.offline=true",
                "--config=build.jobs=2",
                "-Pci",
                "-Etest(real)",
                "--failure-output=final",
                "--filterset",
                "--config"
            ]
        );
        for option in [
            "--manifest-path=member/Cargo.toml",
            "--target=wasm32-wasip1",
            "--target-dir=/build",
            "-Zunstable-options",
            "--timings",
        ] {
            invocation.arguments.push(option.into());
            invocation.arguments.push("--fail-fast".into());
            let list = nextest_list_invocation(&invocation).unwrap();
            assert!(list.reuse_options.is_none(), "{option}");
            assert!(list.arguments.contains(&option.to_owned()));
            invocation
                .arguments
                .truncate(invocation.arguments.len() - 2);
        }
    }

    #[test]
    fn nextest_version_handshake_preserves_the_cargo_toolchain_selector() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::NextestRun,
            arguments: vec![
                "+1.95.0".into(),
                "nextest".into(),
                "run".into(),
                "-p".into(),
                "fixture".into(),
            ],
            runner_arguments: Vec::new(),
        };
        assert_eq!(
            nextest_version_arguments(&invocation),
            ["+1.95.0", "nextest", "--version"]
        );
    }

    #[test]
    fn stock_libtest_presentation_and_scheduling_options_do_not_change_discovery() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::CargoTest,
            arguments: vec!["test".into(), "cargo-filter".into()],
            runner_arguments: [
                "runner-filter",
                "--nocapture",
                "--show-output",
                "--format=json",
                "--color",
                "never",
                "--test-threads=4",
                "--fail-fast",
                "--shuffle-seed",
                "17",
                "-Zunstable-options",
                "--exclude-should-panic",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        };
        let selection = rust_libtest_selection(&invocation).unwrap();
        assert_eq!(
            selection.list_arguments,
            [
                "cargo-filter",
                "runner-filter",
                "-Zunstable-options",
                "--exclude-should-panic"
            ]
        );
    }

    /// `-Z` and its feature as two words keep both, as one does.
    #[test]
    fn an_unstable_flag_and_its_feature_as_two_words_are_kept_together() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::CargoTest,
            arguments: vec!["test".into()],
            runner_arguments: ["-Z", "unstable-options", "--exclude-should-panic"]
                .map(str::to_owned)
                .to_vec(),
        };
        let selection = rust_libtest_selection(&invocation).unwrap();
        assert_eq!(
            selection.list_arguments,
            ["-Z", "unstable-options", "--exclude-should-panic"]
        );
    }

    #[test]
    fn cargo_test_options_are_not_mistaken_for_the_test_name_filter() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::CargoTest,
            arguments: vec![
                "test".into(),
                "--manifest-path".into(),
                "nested/Cargo.toml".into(),
                "--features=one,two".into(),
                "needle".into(),
            ],
            runner_arguments: vec!["--ignored".into(), "other".into()],
        };
        let selection = rust_libtest_selection(&invocation).unwrap();
        assert_eq!(selection.list_arguments, ["needle", "--ignored", "other"]);
    }

    #[test]
    fn libtest_thread_count_is_preserved_as_runner_scheduling() {
        for (arguments, count) in [
            (vec!["--test-threads", "1"], 1),
            (vec!["--test-threads=8"], 8),
        ] {
            let invocation = CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::CargoTest,
                arguments: vec!["test".into()],
                runner_arguments: arguments.into_iter().map(str::to_owned).collect(),
            };
            let selection = rust_libtest_selection(&invocation).unwrap();
            assert!(selection.list_arguments.is_empty());
            assert_eq!(selection.test_threads, Some(count));
        }
    }

    /// Each libtest option that needs a value refuses to go without one,
    /// an attached value is kept or dropped by what it does, and a second
    /// `--` is the runner's own argument.
    #[test]
    fn libtest_options_keep_or_drop_their_values_by_what_they_do() {
        let select = |runner: &[&str]| {
            rust_libtest_selection(&CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::CargoTest,
                arguments: vec!["test".into()],
                runner_arguments: runner.iter().map(|argument| argument.to_string()).collect(),
            })
            .map(|selection| selection.list_arguments)
            .map_err(|error| error.to_string())
        };
        assert_eq!(
            select(&[
                "--skip=slow",
                "-Zflag",
                "--format=terse",
                "--color",
                "always"
            ]),
            Ok(vec!["--skip=slow".to_owned(), "-Zflag".to_owned()])
        );
        for (runner, refusal) in [
            (&["--skip"][..], "libtest --skip has no filter value"),
            (&["-Z"][..], "libtest -Z has no feature value"),
            (&["--logfile"][..], "libtest --logfile has no value"),
            (&["--skip="][..], "does not recognize option --skip="),
            (&["--format="][..], "does not recognize option --format="),
            (&["--list"][..], "does not execute a test suite"),
        ] {
            let error = select(runner).unwrap_err();
            assert!(error.contains(refusal), "{runner:?}: {error}");
        }
        let words = |command: &str| {
            cargo_invocation(
                Path::new("."),
                &command.split(' ').map(str::to_owned).collect::<Vec<_>>(),
            )
            .unwrap()
            .runner_arguments
        };
        assert_eq!(words("cargo test -- a -- b"), ["a", "--", "b"]);
        // A nextest option that is refused says so before it says its value is missing.
        let list = |arguments: &[&str]| {
            nextest_list_invocation(&CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::NextestRun,
                arguments: ["nextest", "run"]
                    .iter()
                    .chain(arguments)
                    .map(|argument| (*argument).to_owned())
                    .collect(),
                runner_arguments: Vec::new(),
            })
            .map_err(|error| error.to_string())
        };
        for (arguments, refusal) in [
            (
                &["--stress-count"][..],
                "nextest option --stress-count has no value",
            ),
            (
                &["--stress-count", "3"][..],
                "cannot yet be assigned exact selected-test identity",
            ),
            (
                &["--stress-count=3"][..],
                "cannot yet be assigned exact selected-test identity",
            ),
            (
                &["--no-run"][..],
                "cannot yet be assigned exact selected-test identity",
            ),
        ] {
            let error = list(arguments).unwrap_err();
            assert!(error.contains(refusal), "{arguments:?}: {error}");
        }
    }

    /// libtest is quiet with `-q`, `--quiet` or terse output in either
    /// spelling; a run that ran nothing is a skip only when it passed.
    #[test]
    fn libtest_quiet_and_skipped_runs_are_read_from_their_arguments_and_output() {
        let quiet = |runner: &[&str]| {
            libtest_quiet(&CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::CargoTest,
                arguments: vec!["test".into()],
                runner_arguments: runner.iter().map(|argument| argument.to_string()).collect(),
            })
        };
        assert!(quiet(&["-q"]) && quiet(&["--quiet"]) && quiet(&["--format=terse"]));
        assert!(quiet(&["--format", "terse"]));
        assert!(!quiet(&["--format", "json"]) && !quiet(&["terse"]) && !quiet(&[]));
        assert!(libtest_skipped(0, "running 0 tests\n"));
        assert!(libtest_skipped(
            0,
            "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured"
        ));
        assert!(!libtest_skipped(101, "running 0 tests\n"));
        assert!(!libtest_skipped(0, "running 1 test\n"));
    }

    /// The alternatives the settled gates left out leave the records too: a
    /// hit on one goes, a hit on one that stayed and any other record stay.
    #[test]
    fn records_of_alternatives_the_gates_left_out_are_dropped() {
        use crate::coverage_report::{BranchAlternativeMeta, BranchMeta};
        let branch = |id: &str, alternatives: &[&str]| BranchMeta {
            id: id.into(),
            kind: "match-arm".into(),
            file: "src/lib.rs".into(),
            line: 1,
            column: 1,
            source: "x".into(),
            alternatives: alternatives
                .iter()
                .map(|alternative| BranchAlternativeMeta {
                    id: (*alternative).into(),
                    label: "x".into(),
                })
                .collect(),
        };
        let measured = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: Vec::new(),
            points: Vec::new(),
            branches: vec![branch("a", &["a:missed"]), branch("b", &["b:missed"])],
            limitations: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let mut settled = measured.clone();
        settled.branches.truncate(1);
        let event = |kind: &str, id: &str| RuntimeEvent {
            event_type: kind.into(),
            id: id.into(),
            vector: None,
            timestamp_ms: 0,
            phase_id: None,
            environment: "server".into(),
        };
        let mut snapshot = RuntimeSnapshot {
            hits: vec!["a:missed".into(), "b:missed".into()].into(),
            events: vec![
                event("hit", "a:missed"),
                event("hit", "b:missed"),
                event("decision", "b:missed"),
            ],
            ..Default::default()
        };
        // Nothing settled away: nothing to look at.
        drop_settled_alternatives(&mut [], &mut Default::default(), &measured, &measured);
        drop_settled_alternatives(&mut [], &mut Default::default(), &measured, &settled);
        snapshot.hits.edit(|hits| hits.insert(0, "0:missed".into()));
        let row = |sequence, reference| EventRef {
            phase: 0,
            sequence,
            reference,
        };
        let mut refs = vec![row(1, 0), row(2, 1), row(3, -1), row(4, 2)];
        retain_measured(
            &mut snapshot,
            &mut refs,
            &["0:missed", "b:missed"].into_iter().collect(),
        );
        assert_eq!(refs, [row(2, 0), row(3, -1)]);
        assert_eq!(snapshot.hits, ["a:missed"]);
        assert_eq!(
            snapshot
                .events
                .iter()
                .map(|event| (event.event_type.as_str(), event.id.as_str()))
                .collect::<Vec<_>>(),
            [("hit", "a:missed"), ("decision", "b:missed")]
        );
    }

    #[test]
    fn sparse_and_dense_hits_keep_each_observations_reference() {
        let hits = vec![
            (192, 1),
            (64, 2),
            (63, 3),
            (0, 0),
            (192, 4),
            (65, 5),
            (64, 6),
        ];
        for names in [193, 64 * hits.len(), 64 * hits.len() + 1] {
            let mut references = [-1; 8];
            assert_eq!(
                number_hits(names, hits.clone(), &mut references),
                [0, 63, 64, 65, 192]
            );
            assert_eq!(&references[1..], [4, 2, 1, 4, 3, 2, -1]);
            assert!(number_hits(names, vec![], &mut []).is_empty());
        }
        assert!(number_hits(0, vec![], &mut []).is_empty());
    }

    /// A record naming a probe the manifest does not have, or a decision
    /// with the wrong number of conditions, is refused; a branch outcome's
    /// hit and an assertion with what its thread wrote before it are kept.
    #[test]
    fn probe_records_are_read_against_the_manifest() {
        use crate::coverage_analysis::PointKind;
        use crate::coverage_report::{
            BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
        };
        use crate::rust_runtime::{RustProbeEntry, RustProbeObservation as O};
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![DecisionMeta {
                id: "d".into(),
                file: "src/lib.rs".into(),
                line: 2,
                column: 4,
                source: "a && b".into(),
                conditions: vec!["a".into(), "b".into()],
                kind: "if".into(),
            }],
            points: vec![PointMeta {
                id: "p".into(),
                kind: PointKind::Statement,
                file: "src/lib.rs".into(),
                line: 1,
                column: 1,
                source: "assert!(a)".into(),
                label: None,
            }],
            branches: vec![BranchMeta {
                id: "b".into(),
                kind: "if".into(),
                file: "src/lib.rs".into(),
                line: 2,
                column: 4,
                source: "a && b".into(),
                alternatives: vec![BranchAlternativeMeta {
                    id: "alt".into(),
                    label: "true".into(),
                }],
            }],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        fn entry(thread: u64, observation: O<'_>) -> RustProbeEntry<'_> {
            RustProbeEntry {
                thread,
                observation,
            }
        }
        let index = EvidenceIndex::new(&manifest);
        let read = |entries: Vec<RustProbeEntry>| snapshot_regions(&index, [entries], "attempt");
        for (entries, expected) in [
            (vec![entry(1, O::Hit { id: "zzz" })], "zzz"),
            (
                vec![entry(
                    1,
                    O::Decision {
                        id: "zzz",
                        values: vec![],
                        outcome: true,
                    },
                )],
                "zzz",
            ),
            (vec![entry(1, O::Assertion { id: "zzz" })], "zzz"),
        ] {
            assert!(
                matches!(read(entries), Err(RustTestRunnerError::UnknownProbe(id)) if id == expected)
            );
        }
        assert!(matches!(
            read(vec![entry(
                1,
                O::Decision {
                    id: "d",
                    values: vec![Some(true)],
                    outcome: true
                }
            )]),
            Err(RustTestRunnerError::InvalidVector {
                expected: 2,
                actual: 1,
                ..
            })
        ));
        let evidence = read(vec![
            entry(1, O::Hit { id: "alt" }),
            entry(
                2,
                O::Decision {
                    id: "d",
                    values: vec![Some(true), Some(false)],
                    outcome: false,
                },
            ),
            entry(1, O::Assertion { id: "p" }),
        ]);
        let first = evidence.unwrap();
        assert_eq!(first.snapshot.hits, ["alt", "d:outcome:false"]);
        assert_eq!(first.snapshot.events.len(), 1);
        assert_eq!(first.snapshot.events[0].id, "alt");
        assert_eq!(first.phases[0].id, "attempt:assertion:3");

        // A helper process can reach the same sites. Hits are a sorted
        // set, while each witnessed occurrence keeps its phase and order.
        let region = || {
            vec![
                entry(1, O::Hit { id: "p" }),
                entry(1, O::Hit { id: "alt" }),
                entry(1, O::Assertion { id: "p" }),
            ]
        };
        let repeated = snapshot_regions(&index, [region(), region()], "helper").unwrap();
        assert_eq!(repeated.snapshot.hits, ["alt", "p"]);
        let witnessed = repeated
            .snapshot
            .events
            .iter()
            .map(|event| (event.id.as_str(), event.phase_id.as_deref().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(
            witnessed,
            [
                ("p", "helper:assertion:3"),
                ("alt", "helper:assertion:3"),
                ("p", "helper:assertion:6"),
                ("alt", "helper:assertion:6"),
            ]
        );

        // The second test uses the same lookup tables and thread number,
        // but cannot witness the first test's pending decision.
        let second =
            snapshot_regions(&index, [vec![entry(2, O::Assertion { id: "p" })]], "second").unwrap();
        assert_eq!(second.phases[0].id, "second:assertion:1");
        assert!(second.snapshot.hits.is_empty());
        assert!(second.snapshot.decisions.is_empty());
        assert!(second.snapshot.events.is_empty());
    }

    #[test]
    fn invalid_or_duplicate_libtest_thread_counts_fail_closed() {
        for arguments in [
            vec!["--test-threads"],
            vec!["--test-threads=0"],
            vec!["--test-threads=abc"],
            vec!["--test-threads", "1", "--test-threads=2"],
        ] {
            let invocation = CargoTestInvocation {
                program: "cargo".into(),
                kind: RustCargoCommandKind::CargoTest,
                arguments: vec!["test".into()],
                runner_arguments: arguments.into_iter().map(str::to_owned).collect(),
            };
            assert!(rust_libtest_selection(&invocation).is_err());
        }
    }

    #[test]
    fn cargo_target_selection_reproduces_when_cargo_runs_doctests() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: RustCargoCommandKind::CargoTest,
            arguments: vec![
                "test".into(),
                "-p".into(),
                "fixture".into(),
                "needle".into(),
            ],
            runner_arguments: vec!["--include-ignored".into()],
        };
        let selection = rust_cargo_execution_selection(&invocation).unwrap();
        assert!(selection.run_libtests);
        assert!(selection.run_doctests);
        assert_eq!(
            selection.doctest_arguments,
            [
                "test",
                "--doc",
                "-p",
                "fixture",
                "needle",
                "--",
                "--include-ignored"
            ]
        );

        let mut explicit_doc = invocation.clone();
        explicit_doc.arguments.insert(1, "--doc".into());
        let selection = rust_cargo_execution_selection(&explicit_doc).unwrap();
        assert!(!selection.run_libtests);
        assert!(selection.run_doctests);

        for target in ["--lib", "--tests", "--all-targets", "--example=demo"] {
            let mut selected = invocation.clone();
            selected.arguments.insert(1, target.into());
            let selection = rust_cargo_execution_selection(&selected).unwrap();
            assert!(selection.run_libtests);
            assert!(!selection.run_doctests);
        }
    }

    #[test]
    fn a_module_the_build_never_compiles_leaves_the_denominator() {
        // `#[cfg(feature = ...)]` with the feature off resolves as a module
        // and is never compiled, so nothing in it can ever be covered.
        // memchr carries thirteen such files for other architectures.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-runner-cfg-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n\n[features]\nextra=[]\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"
#[cfg(feature = "extra")]
mod extra;

pub fn kept(value: i32) -> i32 {
    if value > 0 { value } else { -value }
}
#[cfg(test)]
mod tests {
    #[test] fn positive() { assert_eq!(super::kept(2), 2); }
    #[test] fn negative() { assert_eq!(super::kept(-2), 2); }
}
"#,
        )
        .unwrap();
        fs::write(
            root.join("src/extra.rs"),
            "pub fn never_built(value: i32) -> i32 {\n    if value > 0 { 1 } else { 0 }\n}\n",
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        // Discovery still reaches it: the module tree is what rustc resolves.
        assert!(
            project
                .source_files
                .iter()
                .any(|file| file == "src/extra.rs"),
            "{:?}",
            project.source_files
        );
        let run = run_prepared_rust_tests(
            &project,
            &["cargo".into(), "test".into(), "--lib".into()],
            "rust-fixture-cfg",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(run.exit_code, 0);
        // Nothing is owed for it: no test of this build could run it.
        let manifest = &run.request.manifest;
        assert!(manifest.unmeasured.is_empty(), "{:?}", manifest.unmeasured);
        let files = manifest.points.iter().map(|point| &point.file);
        let files = files.chain(manifest.decisions.iter().map(|decision| &decision.file));
        let files = files.chain(manifest.branches.iter().map(|branch| &branch.file));
        assert_eq!(
            files.collect::<BTreeSet<_>>(),
            BTreeSet::from([&"src/lib.rs".to_owned()])
        );
        // The tests cover everything the build compiled.
        let report =
            crate::frontend_protocol::analyze_frontend_results(&run.declaration, &run.request)
                .unwrap();
        assert_eq!(
            report.view.summary.lines.percentage, 100.0,
            "what the build left out must not read as uncovered"
        );
        // A filter can select no test even though the same compiled
        // project just produced assertion records.
        let empty = run_prepared_rust_tests(
            &project,
            &[
                "cargo".into(),
                "test".into(),
                "--lib".into(),
                "--".into(),
                "--exact".into(),
                "no_such_test".into(),
            ],
            "rust-fixture-filtered",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(empty.exit_code, 0);
        assert!(empty.request.raw_results.is_empty());
        fs::remove_dir_all(&root).ok();
        // A test that includes that module by its path compiles it, though the
        // library does not: what it ran counts.
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        let write = |file: &str, text: &str| fs::write(root.join(file), text).unwrap();
        write(
            "Cargo.toml",
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n\n[features]\nextra=[]\n",
        );
        write("src/lib.rs", "#[cfg(feature = \"extra\")]\nmod extra;\n");
        write(
            "src/extra.rs",
            "pub fn sign(value: i32) -> i32 {\n    if value > 0 { 1 } else { 0 }\n}\n",
        );
        write(
            "tests/extra.rs",
            "#[path = \"../src/extra.rs\"]\nmod extra;\n#[test]\nfn both() {\n    assert_eq!(extra::sign(2), 1);\n    assert_eq!(extra::sign(-2), 0);\n}\n",
        );
        let project = prepare_rust_project(&root, None).unwrap();
        let run = run_prepared_rust_tests(
            &project,
            &["cargo".into(), "test".into(), "--tests".into()],
            "rust-fixture-path",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(run.exit_code, 0);
        let manifest = &run.request.manifest;
        assert!(manifest.points.iter().any(|it| it.file == "src/extra.rs"));
        assert!(manifest.unmeasured.is_empty(), "{:?}", manifest.unmeasured);
        let report =
            crate::frontend_protocol::analyze_frontend_results(&run.declaration, &run.request)
                .unwrap();
        assert_eq!(report.view.summary.lines.percentage, 100.0);
        assert_eq!(report.view.summary.branches.percentage, 100.0);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn assertion_occurrences_are_retained_without_automatic_asserted_credit() {
        // Records are appended in execution order, so what a thread wrote
        // before it passed an assertion was in scope for that check. Without
        // this every Rust line read "execution only", however thoroughly the
        // tests checked it.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-runner-assert-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"
pub fn checked(value: i32) -> i32 {
    value * 2
}
pub fn unchecked(value: i32) -> i32 {
    value + 1
}
#[cfg(test)]
mod tests {
    #[test]
    fn asserts() {
        let doubled = super::checked(2);
        assert_eq!(doubled, 4);
    }
    #[test]
    fn asserts_nothing() {
        let _ = super::unchecked(1);
    }
}
"#,
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        let run = run_prepared_rust_tests(
            &project,
            &["cargo".into(), "test".into(), "--lib".into()],
            "rust-fixture-assert",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(run.exit_code, 0);

        // The asserting test carries an assertion phase that passed; the
        // other carries none.
        let phases = |test: &str| {
            run.request
                .raw_results
                .iter()
                .find(|result| result.test.ends_with(test))
                .unwrap_or_else(|| panic!("no test {test}"))
                .phases
                .clone()
        };
        let asserting = phases("asserts");
        assert!(
            !asserting.is_empty(),
            "the asserting test recorded no phase"
        );
        assert!(
            asserting
                .iter()
                .all(|phase| phase.kind == "assertion" && phase.status.as_deref() == Some("passed"))
        );
        assert!(
            phases("asserts_nothing").is_empty(),
            "a test that checks nothing witnesses nothing"
        );

        let report =
            crate::frontend_protocol::analyze_frontend_results(&run.declaration, &run.request)
                .unwrap();
        let level = |line: usize| {
            report
                .view
                .lines
                .iter()
                .find(|entry| entry.file == "src/lib.rs" && entry.line == line)
                .map(|entry| entry.confidence.level.clone())
                .unwrap_or_else(|| panic!("no line {line}"))
        };
        // Both executed. Assertion meaning is supplied later by assertions.json.
        assert_eq!(level(3), "executed");
        assert_eq!(level(6), "executed");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn libtest_filters_select_the_tests_plain_cargo_would_run() {
        // The user's filters were parsed and never applied: every artifact
        // was listed bare, so `--skip` and a name filter changed nothing and
        // Supercov ran a test plain Cargo did not (tokio, 1414 against 1413).
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-runner-filters-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"
pub fn value(flag: bool) -> i32 { if flag { 1 } else { 0 } }
#[cfg(test)]
mod tests {
    #[test] fn alpha() { assert_eq!(super::value(true), 1); }
    #[test] fn beta() { assert_eq!(super::value(false), 0); }
    #[test] #[ignore] fn gamma_slow() { assert_eq!(super::value(true), 1); }
}
"#,
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        let names = |run: &str, command: &[&str]| {
            let run = run_prepared_rust_tests(
                &project,
                &command
                    .iter()
                    .map(|word| (*word).into())
                    .collect::<Vec<String>>(),
                run,
                "2026-08-26T00:00:00.000Z",
                None,
                &[],
                &mut Vec::new(),
            )
            .unwrap();
            assert_eq!(run.exit_code, 0, "{:?}", run.request.raw_results);
            let mut names = run
                .request
                .raw_results
                .iter()
                .map(|result| {
                    (
                        result.test.rsplit("::").next().unwrap().to_owned(),
                        result.status.clone().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        // Everything: the ignored test is listed and reported skipped.
        assert_eq!(
            names("rust-fixture-filters-1", &["cargo", "test", "--lib"]),
            [
                ("alpha".to_owned(), "passed".to_owned()),
                ("beta".to_owned(), "passed".to_owned()),
                ("gamma_slow".to_owned(), "skipped".to_owned()),
            ]
        );
        // A name filter and `--skip` narrow the enumeration as libtest does.
        assert_eq!(
            names(
                "rust-fixture-filters-2",
                &["cargo", "test", "--lib", "alpha"]
            ),
            [("alpha".to_owned(), "passed".to_owned())]
        );
        assert_eq!(
            names(
                "rust-fixture-filters-3",
                &["cargo", "test", "--lib", "--", "--skip", "beta"]
            ),
            [
                ("alpha".to_owned(), "passed".to_owned()),
                ("gamma_slow".to_owned(), "skipped".to_owned()),
            ]
        );
        // `--ignored` lists the ignored test, and then it has to RUN.
        assert_eq!(
            names(
                "rust-fixture-filters-4",
                &["cargo", "test", "--lib", "--", "--ignored"]
            ),
            [("gamma_slow".to_owned(), "passed".to_owned())]
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn libtest_processes_run_in_their_package_directory() {
        // Cargo runs a test binary in its package's directory, and tokio's
        // `basic_fs` reads `Cargo.toml` from there; the workspace root has a
        // different manifest.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-runner-cwd-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("member/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = ['member']\nresolver = '2'\n",
        )
        .unwrap();
        fs::write(
            root.join("member/Cargo.toml"),
            "[package]\nname='member'\nversion='0.0.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(
            root.join("member/src/lib.rs"),
            r#"
pub fn manifest() -> String {
    std::fs::read_to_string("Cargo.toml").unwrap()
}
#[cfg(test)]
mod tests {
    #[test] fn reads_own_manifest() { assert!(super::manifest().contains("name='member'")); }
}
"#,
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        let run = run_prepared_rust_tests(
            &project,
            &["cargo".into(), "test".into(), "--lib".into()],
            "rust-fixture-cwd",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(run.exit_code, 0, "{:?}", run.request.raw_results);
        assert_eq!(run.request.raw_results.len(), 1);
        assert_eq!(run.request.raw_results[0].status.as_deref(), Some("passed"));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn cargo_libtest_runs_produce_queryable_owned_evidence() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-runner-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"
pub fn choose(left: bool, right: bool) -> i32 {
    if left && right { 1 } else { 0 }
}
pub fn pick(value: i32) -> &'static str {
    match value {
        0 => "zero",
        1 => "one",
        _ => "many",
    }
}
pub fn total(values: &[i32]) -> i32 {
    let mut sum = 0;
    for value in values {
        sum += value;
    }
    sum
}
pub fn first_even(values: &[i32]) -> Option<i32> {
    let mut index = 0;
    while index < values.len() {
        if values[index] % 2 == 0 {
            return Some(values[index]);
        }
        index += 1;
    }
    None
}
pub fn parse_twice(text: &str) -> Option<i32> {
    let value: i32 = text.parse().ok()?;
    Some(value * 2)
}
pub fn describe(value: Option<i32>, flag: bool) -> &'static str {
    if let Some(inner) = value && inner > 0 && flag {
        "positive"
    } else {
        "other"
    }
}
pub fn depth(n: u32) -> Result<u32, String> {
    if n == 0 {
        Ok(0)
    } else {
        let below = depth(n - 1)?;
        Ok(below + 1)
    }
}
#[cfg(test)]
mod tests {
    #[test] fn false_path() { assert_eq!(super::choose(false, true), 0); }
    #[test] fn true_path() { assert_eq!(super::choose(true, true), 1); }
    #[test] #[ignore] fn ignored_path() { unreachable!(); }
    #[test] fn pick_zero() { assert_eq!(super::pick(0), "zero"); }
    #[test] fn pick_many() { assert_eq!(super::pick(7), "many"); }
    #[test] fn total_empty() { assert_eq!(super::total(&[]), 0); }
    #[test] fn total_some() { assert_eq!(super::total(&[1, 2]), 3); }
    #[test] fn first_even_empty() { assert_eq!(super::first_even(&[]), None); }
    #[test] fn first_even_found() { assert_eq!(super::first_even(&[1, 4]), Some(4)); }
    #[test] fn parse_ok() { assert_eq!(super::parse_twice("4"), Some(8)); }
    #[test] fn parse_bad() { assert_eq!(super::parse_twice("x"), None); }
    #[test] fn chain_taken() { assert_eq!(super::describe(Some(1), true), "positive"); }
    #[test] fn chain_pattern_fails() { assert_eq!(super::describe(None, true), "other"); }
    #[test] fn chain_negative() { assert_eq!(super::describe(Some(-1), true), "other"); }
    #[test] fn chain_flag_fails() { assert_eq!(super::describe(Some(1), false), "other"); }
    #[test] fn deep_recursion() { assert_eq!(super::depth(5_000), Ok(5_000)); }
}
"#,
        )
        .unwrap();
        let project = prepare_rust_project(&root, None).unwrap();
        // Doctests need the CLI binary standing in for rustdoc, which this
        // test binary cannot do; scripts/rust-public-cargo-integration.mjs
        // covers them end to end. `--lib` keeps this run to the libtests.
        let run = run_prepared_rust_tests(
            &project,
            &["cargo".into(), "test".into(), "--lib".into()],
            "rust-fixture",
            "2026-08-26T00:00:00.000Z",
            None,
            &[],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(run.exit_code, 0);
        assert_eq!(run.request.raw_results.len(), 16);
        let statuses = run
            .request
            .raw_results
            .iter()
            .filter_map(|result| result.status.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(
            statuses
                .iter()
                .filter(|status| **status == "skipped")
                .count(),
            1
        );
        assert_eq!(
            statuses
                .iter()
                .filter(|status| **status == "passed")
                .count(),
            15
        );

        // The let chain's condition vectors, with the pattern's outcome
        // derived: [let Some(inner) = value, inner > 0, flag].
        let chain = &run
            .request
            .manifest
            .decisions
            .iter()
            .find(|decision| decision.source.starts_with("let Some(inner) = value"))
            .expect("the let chain is a decision")
            .id;
        let chain_vectors = |test: &str| {
            let result = run
                .request
                .raw_results
                .iter()
                .find(|result| result.test.ends_with(test))
                .unwrap_or_else(|| panic!("no test {test}"));
            let snapshot = result
                .runtime
                .iter()
                .flat_map(|snapshot| &snapshot.decisions)
                .find(|decision| decision.id == *chain)
                .unwrap_or_else(|| panic!("{test} recorded no chain decision"));
            snapshot
                .vectors
                .iter()
                .map(|vector| (vector.values.clone(), vector.outcome))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            chain_vectors("chain_taken"),
            [(vec![Some(true), Some(true), Some(true)], true)]
        );
        assert_eq!(
            chain_vectors("chain_pattern_fails"),
            [(vec![Some(false), None, None], false)]
        );
        assert_eq!(
            chain_vectors("chain_negative"),
            [(vec![Some(true), Some(false), None], false)]
        );
        assert_eq!(
            chain_vectors("chain_flag_fails"),
            [(vec![Some(true), Some(true), Some(false)], false)]
        );
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let archive = root.join("evidence.raw.gz");
        let entries = crate::evidence_archive::canonicalize_entries(run.archive_entries()).unwrap();
        write_archive(entries.clone(), &archive).unwrap();
        let request = ArchiveReportRequest {
            archive_path: archive,
            run_id: "rust-fixture".into(),
            generated_at: "2026-08-26T00:00:00.000Z".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(0)),
            test_filter: None,
        };
        let report = analyze_coverage_archive(&request).unwrap();
        assert_eq!(report.view.tests.len(), 16);
        assert!(report.view.summary.lines.covered > 0);
        assert!(report.view.summary.decisions > 0);

        // Loops, the try operator and the logical operator, each with both
        // outcomes attributed to the test that produced it.
        let single = |kind: &str| {
            let mut found = report
                .view
                .branches
                .iter()
                .filter(|branch| branch.meta.kind == kind);
            let branch = found.next().unwrap_or_else(|| panic!("no {kind} branch"));
            assert!(found.next().is_none(), "more than one {kind} branch");
            branch
        };
        let tests_of = |branch: &crate::coverage_report::BranchResult, label: &str| {
            branch
                .alternatives
                .iter()
                .find(|alternative| alternative.label == label)
                .unwrap_or_else(|| panic!("{} has no alternative {label}", branch.meta.kind))
                .tests
                .clone()
        };
        let for_loop = single("for-loop");
        assert_eq!(
            tests_of(for_loop, "zero iterations"),
            ["src/lib.rs::tests::total_empty"]
        );
        assert_eq!(
            tests_of(for_loop, "entered"),
            ["src/lib.rs::tests::total_some"]
        );
        let while_loop = single("while-loop");
        assert_eq!(
            tests_of(while_loop, "zero iterations"),
            ["src/lib.rs::tests::first_even_empty"]
        );
        assert_eq!(
            tests_of(while_loop, "entered"),
            ["src/lib.rs::tests::first_even_found"]
        );
        // `depth` adds a second `?`; the one in `parse_twice` is the one
        // exercised both ways.
        let try_operator = report
            .view
            .branches
            .iter()
            .find(|branch| {
                branch.meta.kind == "try-operator" && branch.meta.source.contains("parse().ok()")
            })
            .expect("parse_twice's try operator");
        assert_eq!(
            tests_of(try_operator, "continued"),
            ["src/lib.rs::tests::parse_ok"]
        );
        assert_eq!(
            tests_of(try_operator, "early return"),
            ["src/lib.rs::tests::parse_bad"]
        );
        let mut logical = report
            .view
            .branches
            .iter()
            .filter(|branch| branch.meta.kind == "logical-and")
            .collect::<Vec<_>>();
        logical.sort_by_key(|branch| (branch.meta.line, branch.meta.column));
        // `left && right` in choose, then the chain's two operators.
        assert_eq!(logical.len(), 3);
        assert_eq!(
            tests_of(logical[0], "short-circuited"),
            ["src/lib.rs::tests::false_path"]
        );
        assert_eq!(
            tests_of(logical[0], "right operand evaluated"),
            ["src/lib.rs::tests::true_path"]
        );
        assert_eq!(
            tests_of(logical[1], "short-circuited"),
            ["src/lib.rs::tests::chain_pattern_fails"]
        );
        assert_eq!(
            tests_of(logical[1], "right operand evaluated"),
            [
                "src/lib.rs::tests::chain_flag_fails",
                "src/lib.rs::tests::chain_negative",
                "src/lib.rs::tests::chain_taken",
            ]
        );
        assert_eq!(
            tests_of(logical[2], "short-circuited"),
            [
                "src/lib.rs::tests::chain_negative",
                "src/lib.rs::tests::chain_pattern_fails",
            ]
        );
        assert_eq!(
            tests_of(logical[2], "right operand evaluated"),
            [
                "src/lib.rs::tests::chain_flag_fails",
                "src/lib.rs::tests::chain_taken",
            ]
        );
        assert!(for_loop.covered && while_loop.covered && try_operator.covered);
        assert!(logical.iter().all(|branch| branch.covered));

        // The match in `pick`: pick(0) selects the first arm; pick(7) passes
        // the first two over and selects the last. Nothing selects `1`.
        let mut arms = report
            .view
            .branches
            .iter()
            .filter(|branch| branch.meta.kind == "match-arm")
            .collect::<Vec<_>>();
        arms.sort_by_key(|branch| branch.meta.line);
        assert_eq!(arms.len(), 3);
        let alternative = |arm: usize, label: &str| {
            arms[arm]
                .alternatives
                .iter()
                .find(|alternative| alternative.label == label)
                .unwrap_or_else(|| panic!("arm {arm} has no alternative {label}"))
        };
        assert_eq!(
            alternative(0, "selected").tests,
            ["src/lib.rs::tests::pick_zero"]
        );
        assert_eq!(
            alternative(0, "not selected").tests,
            ["src/lib.rs::tests::pick_many"]
        );
        assert!(!alternative(1, "selected").covered);
        assert_eq!(
            alternative(1, "not selected").tests,
            ["src/lib.rs::tests::pick_many"]
        );
        assert_eq!(arms[2].alternatives.len(), 1);
        assert_eq!(
            alternative(2, "selected").tests,
            ["src/lib.rs::tests::pick_many"]
        );
        assert!(arms[0].covered && !arms[1].covered && arms[2].covered);

        fs::remove_dir_all(root).unwrap();
    }
}
