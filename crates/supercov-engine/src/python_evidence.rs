//! Validation and normalization of the Python runtime's evidence records.
//!
//! Each Supercov-hooked interpreter publishes commit-framed records into
//! its own mmap: the process identity, every phase it entered (with the exact
//! test identity that phase stands for), runner outcomes, hits, decision
//! vectors and any measurement limitation the runtime detected. The one-byte
//! commit marker is written last, so records completed before a hard kill
//! remain readable while a torn tail stays inert.
//!
//! Probes do not write records: they store bytes into their context's slot, a
//! small mapped file beside the transport, and the runtime harvests a slot into
//! records when a phase ends. A process that dies between harvests leaves its
//! slots behind; `layout.json`, written once per run, says which obligation or
//! decision vector each byte stands for, and the slot's bytes are read as the
//! last records of its process. Rust joins those records into the shared
//! frontend protocol; the runtime never computes a verdict.

use crate::fault_fs as fs;
use crate::hits::{Hits, Marks};
use std::sync::Arc;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek},
    path::{Path, PathBuf},
};

use memmap2::{Mmap, MmapOptions};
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

pub const PYTHON_EVIDENCE_VERSION: u32 = 1;
pub const PYTHON_FRONTEND_VERSION: &str = "python-probes-v1";
pub const PYTEST_RUNNER: &str = "pytest";
pub const UNITTEST_RUNNER: &str = "unittest";

const TRANSPORT_MAGIC: &[u8; 8] = b"SCVPYTH1";
/// Version 2 checksums records with CRC-32; version 1 used FNV-1a, and the
/// runtime computed it a byte at a time in Python -- two microseconds of every
/// record's five. Evidence kept from a failed run by an older runtime still
/// reads, by its own checksum.
const TRANSPORT_VERSION: u32 = 2;
const TRANSPORT_HEADER_SIZE: usize = 64;
const TRANSPORT_RECORD_HEADER_SIZE: usize = 16;
const TRANSPORT_MAX_RECORD_SIZE: usize = 4 * 1024 * 1024;
/// The runtime's blocks of a slot; only a slot's last can be shorter.
const HARVEST_BLOCK: usize = 1024;

fn default_runner() -> String {
    PYTEST_RUNNER.into()
}

fn python_runner(runner: &str) -> bool {
    matches!(runner, PYTEST_RUNNER | UNITTEST_RUNNER)
}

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
        python: String,
        executable: String,
        argv: Vec<String>,
    },
    Worker {
        worker: String,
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
        /// synthesised tests that cannot name a file.
        #[serde(default)]
        file: Option<String>,
        /// The test's markers, as pytest's `-m` reads them.
        #[serde(default)]
        tags: Vec<String>,
    },
    Hit {
        ctx: u64,
        id: String,
    },
    /// Many hits of one context in one record: the probe frontend harvests
    /// a context's array at the phase switch and writes what it found at
    /// once, instead of a record per first hit.
    Hits {
        ctx: u64,
        ids: Vec<String>,
    },
    /// What was read out of a slot, by position in the slot after its
    /// header: the layout's ids first, then its decisions' regions. Made
    /// here, never written by the runtime.
    #[serde(skip)]
    SlotHits {
        ctx: u64,
        positions: Vec<u32>,
    },
    Dec {
        ctx: u64,
        id: String,
        v: String,
        o: u8,
    },
    /// One outcome a mutant's value probe saw in a context, once per site
    /// and outcome: an operand relation (`lt`, `eq`, `gt`, `unordered`), or
    /// whether the mutant's value was the original's (`same`, `differs`).
    Cmp {
        ctx: u64,
        id: String,
        o: String,
    },
    /// Many such outcomes of one context, written as it ends: (id, outcome).
    Cmps {
        ctx: u64,
        v: Vec<(String, String)>,
    },
    /// Many decision vectors of one context: (id, digits, outcome).
    Decs {
        ctx: u64,
        v: Vec<(String, String, u8)>,
    },
    /// The first assertion of a call phase: what the context recorded before
    /// this record is the assertion's evidence too.
    Assert {
        ctx: u64,
    },
    /// One assertion site a call phase reached, once per site per test.
    /// `unittest` reports the caller's frame and pytest reports the line its
    /// rewriter recorded; both are resolved against the syntax inventory, and
    /// a frame naming no inventoried site witnesses nothing.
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
pub enum PythonEvidenceError {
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
    UnsupportedPython(String),
}

impl std::fmt::Display for PythonEvidenceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(reason) => write!(formatter, "could not read Python evidence: {reason}"),
            Self::UnsafeEntry(name) => write!(formatter, "unsafe Python evidence entry: {name}"),
            Self::InvalidRecord { file, line, reason } => {
                write!(formatter, "invalid Python evidence record {file}:{line}: {reason}")
            }
            Self::InvalidTransport { file, reason } => {
                write!(formatter, "invalid Python evidence transport {file}: {reason}")
            }
            Self::DroppedRecords { file, count } => write!(
                formatter,
                "Python evidence transport {file} exhausted its bounded capacity and dropped {count} record(s)"
            ),
            Self::RunMismatch { expected, actual } => write!(
                formatter,
                "Python evidence belongs to run {actual}, expected {expected}"
            ),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported Python evidence version {version}")
            }
            Self::UnknownContext { file, line, context } => write!(
                formatter,
                "Python evidence {file}:{line} references undeclared context {context}"
            ),
            Self::UnknownObligation(id) => {
                write!(formatter, "Python runtime reported an unknown obligation: {id}")
            }
            Self::InvalidVector {
                id,
                expected,
                actual,
            } => write!(
                formatter,
                "Python decision {id} reported {actual} condition values, expected {expected}"
            ),
            Self::NoInterpreter => formatter.write_str(
                "no Supercov-hooked Python interpreter ran: the test command did not start CPython 3.9+ with Supercov's start-up hook (PYTHONPATH may be ignored by -I/-E/-S, or the runner is not Python)",
            ),
            Self::NoTests => formatter.write_str(
                "the Python run produced no test outcomes; Supercov measures Python through pytest and unittest",
            ),
            Self::UnsupportedPython(version) => write!(
                formatter,
                "Supercov measures CPython 3.9 or newer; the test command ran Python {version}"
            ),
        }
    }
}

impl std::error::Error for PythonEvidenceError {}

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

/// A runtime path, project-relative. Python reports both forms: a frame's
/// `co_filename` is whatever the interpreter loaded, absolute or relative. A
/// path outside the project names nothing.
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
    hits: BTreeSet<String>,
    /// Hits and decision vectors a harvest named by slot byte, as positions
    /// after the slot's header, repeats included: turned into ids and vectors
    /// once, when the phase's snapshot is built. A subprocess-heavy run
    /// harvests millions, and an owned id per hit was most of reading its
    /// evidence.
    slot_hits: Vec<u32>,
    vectors: BTreeMap<String, ObservedVectors>,
    /// Each mutant probe site's outcomes (`docs/design/python-mutants.md`).
    comparisons: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone)]
struct RuntimeLimitation {
    id: String,
    reason: String,
    file: Option<String>,
    obligation: Option<String>,
}

#[derive(Debug, Default)]
struct Evidence {
    interpreters: usize,
    python_versions: BTreeSet<String>,
    per_identity: BTreeMap<Identity, Observations>,
    background: BTreeMap<String, Observations>,
    outcomes: OutcomesByAttempt,
    runners: RunnersByAttempt,
    test_files: TestFilesByAttempt,
    test_tags: TestTagsByAttempt,
    limitations: BTreeMap<(String, Option<String>, Option<String>), RuntimeLimitation>,
    /// What slot hits are positions in.
    layout: Option<SlotLayout>,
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

use crate::served_tests::REQUEST_WORKER;

fn read_evidence_directory(
    directory: &Path,
    run_id: &str,
) -> Result<Evidence, PythonEvidenceError> {
    read_evidence_directory_with(directory, run_id, &shared_slot_bytes, Ahead::default())
}

/// Reads a slot a process kept in shared memory, by the object's name: what
/// it held, or None when nothing holds it any more.
type SharedSlots<'a> = &'a dyn Fn(&[u8]) -> Result<Option<Vec<u8>>, PythonEvidenceError>;

fn read_evidence_directory_with(
    directory: &Path,
    run_id: &str,
    shared: SharedSlots<'_>,
    mut ahead: Ahead,
) -> Result<Evidence, PythonEvidenceError> {
    let mut evidence = Evidence::default();
    // fault-site: python-evidence.read-evidence-directory-with.read-dir
    let mut files = match fs::read_dir(directory) {
        Ok(entries) => entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| PythonEvidenceError::Io(error.to_string()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(PythonEvidenceError::Io(error.to_string())),
    };
    files.sort_by_key(|entry| entry.file_name());
    let mut transports = Vec::new();
    let mut slots = BTreeMap::<String, Vec<(String, PathBuf)>>::new();
    let mut layout_path = None;
    for entry in files {
        // A listed name is one component, never `.` or `..`: it cannot
        // reach outside the directory.
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| PythonEvidenceError::UnsafeEntry("<non-utf8>".into()))?;
        // A layout write cut short by the process dying; another process of
        // the run, or none, published the whole file.
        if name.starts_with(SLOT_LAYOUT_NAME) && name.ends_with(".partial") {
            continue;
        }
        // fault-site: python-evidence.read-evidence-directory-with.entry-metadata
        let Some(metadata) = entry_metadata(&name, &entry.path())? else {
            continue;
        };
        if !metadata.file_type().is_file() {
            return Err(PythonEvidenceError::UnsafeEntry(name));
        }
        if name == SLOT_LAYOUT_NAME {
            layout_path = Some(entry.path());
        } else if name.ends_with(".mmap") {
            transports.push((name, entry.path()));
        } else if let Some((slot_name, transport)) = name.strip_suffix(".shm").and_then(|stem| {
            let (transport, number) = stem.rsplit_once('.')?;
            number
                .parse::<u64>()
                .ok()
                .map(|_| (format!("{stem}.slot"), format!("{transport}.mmap")))
        }) {
            if let Some(path) = materialize_shared_slot(&entry.path(), &slot_name, shared)? {
                slots.entry(transport).or_default().push((slot_name, path));
            }
        } else if let Some(transport) = name
            .strip_suffix(".slot")
            .and_then(|stem| stem.rsplit_once('.'))
            .filter(|(_, number)| number.parse::<u64>().is_ok())
            .map(|(transport, _)| format!("{transport}.mmap"))
        {
            // Created and killed before it was sized: nothing was written.
            if metadata.len() > 0 {
                slots
                    .entry(transport)
                    .or_default()
                    .push((name, entry.path()));
            }
        } else {
            return Err(PythonEvidenceError::UnsafeEntry(name));
        }
    }
    let layout = match layout_path {
        Some(path) => {
            let bytes =
                fs::read(&path).map_err(|error| PythonEvidenceError::Io(error.to_string()))?;
            Some(ahead.layout(&bytes)?)
        }
        None => None,
    };
    // Each process's transport and slots are read and parsed on their own --
    // a subprocess-heavy suite leaves tens of thousands -- and applied to the
    // run's evidence in the order they are listed, as they were one by one.
    let work = transports
        .into_iter()
        .map(|(name, path)| {
            let owned = slots.remove(&name).unwrap_or_default();
            (name, path, owned)
        })
        .collect::<Vec<_>>();
    let parse = |(name, path, owned): &(String, PathBuf, Vec<(String, PathBuf)>)| {
        let contents = map_evidence(path)?;
        let slot_contents = owned
            .iter()
            // fault-site: python-evidence.read-evidence-directory-with.map-slot
            .filter_map(|(slot, path)| match map_slot(path) {
                Ok(Some(contents)) => Some(Ok((slot.clone(), contents))),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let nothing = NOTHING_READ;
        let read = ahead.transports.get(name).unwrap_or(&nothing);
        parse_transport(name, &contents, &slot_contents, layout.as_ref(), read)
    };
    let parsed = crate::threads::parallel_map(&work, parse);
    for ((name, _, _), parsed) in work.iter().zip(parsed) {
        let mut parsed = parsed?;
        if let Some(read) = ahead.transports.remove(name) {
            parsed.records.splice(..0, read.records);
        }
        apply_transport(name, parsed, run_id, &mut evidence)?;
    }
    evidence.layout = layout;
    if let Some((_, orphans)) = slots.into_iter().next() {
        return Err(PythonEvidenceError::InvalidTransport {
            file: orphans[0].0.clone(),
            reason: "a slot was left without its process's transport".into(),
        });
    }
    Ok(evidence)
}

/// An evidence entry's metadata, or None for a slot gone since the listing.
///
/// A process that outlived the test command -- multiprocessing's resource
/// tracker is one -- can close between the listing and this read. It harvested
/// its slot into its transport first, so a slot that is gone holds nothing to
/// miss. Anything else missing is still an error.
#[track_caller]
fn entry_metadata(name: &str, path: &Path) -> Result<Option<fs::Metadata>, PythonEvidenceError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && name.ends_with(".slot") => {
            Ok(None)
        }
        Err(error) => Err(PythonEvidenceError::Io(error.to_string())),
    }
}

/// A slot a macOS process kept in POSIX shared memory, which `marker` names,
/// copied into an ordinary slot file beside it and then removed: evidence kept
/// after a failed publication must hold what it held, and nothing else frees
/// an object whose process was killed. None when there is nothing to read --
/// the process closed and removed it, died before creating it, or its bytes
/// were copied out by an earlier read, whose slot file the listing holds.
fn materialize_shared_slot(
    marker: &Path,
    slot_name: &str,
    shared: SharedSlots<'_>,
) -> Result<Option<PathBuf>, PythonEvidenceError> {
    let slot = marker.with_file_name(slot_name);
    if fs::symlink_metadata(&slot).is_ok() {
        return Ok(None);
    }
    let contents = match fs::read(marker) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(PythonEvidenceError::Io(error.to_string())),
    };
    // Killed between creating the marker and writing the name into it.
    if contents.is_empty() {
        return Ok(None);
    }
    // `<name> <slot bytes>`: macOS rounds the object itself up to a page.
    let unsafe_marker = || PythonEvidenceError::UnsafeEntry(marker.to_string_lossy().into_owned());
    let (name, size) = std::str::from_utf8(&contents)
        .ok()
        .and_then(|text| text.split_once(' '))
        .and_then(|(name, size)| Some((name.as_bytes(), size.parse::<usize>().ok()?)))
        .ok_or_else(unsafe_marker)?;
    if name.len() > 31
        || name.first() != Some(&b'/')
        || !name[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'.')
    {
        return Err(unsafe_marker());
    }
    shared(name)?
        // Created and killed before it was sized: nothing was written.
        .filter(|bytes| !bytes.is_empty())
        .map(|mut bytes| {
            if bytes.len() < size {
                return Err(PythonEvidenceError::InvalidTransport {
                    file: slot_name.into(),
                    reason: "a shared slot is smaller than its process sized it".into(),
                });
            }
            bytes.truncate(size);
            let partial = marker.with_file_name(format!("{slot_name}.partial"));
            fs::write(&partial, bytes)
                .and_then(|()| fs::rename(&partial, &slot))
                .map_err(|error| PythonEvidenceError::Io(error.to_string()))?;
            Ok(slot)
        })
        .transpose()
}

/// Only the macOS runtime keeps slots in shared memory.
#[cfg(target_os = "macos")]
fn shared_slot_bytes(name: &[u8]) -> Result<Option<Vec<u8>>, PythonEvidenceError> {
    use std::os::fd::FromRawFd;
    let name = std::ffi::CString::new(name)
        .map_err(|_| PythonEvidenceError::UnsafeEntry("<shared slot name>".into()))?;
    // SAFETY: a NUL-terminated name; the descriptor is owned by `file` below.
    let descriptor = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY) };
    if descriptor < 0 {
        let error = std::io::Error::last_os_error();
        return if error.kind() == std::io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(PythonEvidenceError::Io(error.to_string()))
        };
    }
    // SAFETY: shm_open returned a fresh descriptor this function owns.
    let file = unsafe { fs::File::from_raw_fd(descriptor) };
    let length = file
        .metadata()
        .map_err(|error| PythonEvidenceError::Io(error.to_string()))?
        .len();
    let bytes = if length == 0 {
        Vec::new()
    } else {
        // SAFETY: read-only; the process that wrote it has stopped measuring.
        unsafe { MmapOptions::new().map(&file) }
            .map_err(|error| PythonEvidenceError::Io(error.to_string()))?
            .to_vec()
    };
    // SAFETY: the same NUL-terminated name.
    unsafe { libc::shm_unlink(name.as_ptr()) };
    Ok(Some(bytes))
}

#[cfg(not(target_os = "macos"))]
fn shared_slot_bytes(_name: &[u8]) -> Result<Option<Vec<u8>>, PythonEvidenceError> {
    Ok(None)
}

/// A slot, or None when it is gone by the time it is opened: taken back by a
/// process that closed after the directory was listed, and so already
/// harvested into its transport.
#[track_caller]
fn map_slot(path: &Path) -> Result<Option<Mmap>, PythonEvidenceError> {
    match fs::open(path) {
        Ok(file) => unsafe { MmapOptions::new().map(&file) }
            .map(Some)
            .map_err(|error| PythonEvidenceError::Io(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(PythonEvidenceError::Io(error.to_string())),
    }
}

#[track_caller]
fn map_evidence(path: &Path) -> Result<Mmap, PythonEvidenceError> {
    let file = fs::open(path).map_err(|error| PythonEvidenceError::Io(error.to_string()))?;
    // The file is immutable from Supercov's perspective after the wrapped
    // interpreter has exited. No mutable alias is created while this map is
    // alive.
    unsafe { MmapOptions::new().map(&file) }
        .map_err(|error| PythonEvidenceError::Io(error.to_string()))
}

const SLOT_LAYOUT_NAME: &str = "layout.json";
/// The widest decision the runtime gives a region, as `supercov_probes`
/// declares it; a wider one records its vectors directly.
const SLOT_MAX_REGION_WIDTH: usize = 6;

/// What each byte of a slot stands for: `SlotLayout::header` bytes naming the
/// context and the layout, one byte per obligation, then a region per decision.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SlotLayout {
    #[allow(dead_code)]
    version: u32,
    digest: String,
    header: usize,
    bytes: usize,
    ids: Vec<String>,
    decisions: Vec<SlotDecision>,
    /// A byte that stands for others besides its own: the probe of a
    /// statement heading a function, loop body or one-condition branch is
    /// the only store its entry, `entered` or outcome gets.
    #[serde(default)]
    implied: Vec<(usize, Vec<usize>)>,
    /// By byte, one more than the place in `implied` of what it stands for:
    /// a suite has a lookup for each byte that each of its tests set.
    #[serde(skip)]
    implied_at: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SlotDecision {
    start: usize,
    width: usize,
    id: String,
    outcome_true: String,
    outcome_false: String,
    logical: Vec<SlotLogical>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SlotLogical {
    evaluated: String,
    short_circuit: String,
    previous_leaves: Vec<usize>,
    operand_leaves: Vec<usize>,
}

impl SlotDecision {
    /// A single condition has a byte per truth; a wider decision a byte per
    /// evaluation mask and outcome, the mask one base-3 digit per condition.
    fn region_bytes(&self) -> usize {
        if self.width == 1 {
            2
        } else {
            2 * 3_usize.pow(self.width as u32)
        }
    }

    /// The vector a region byte stands for: what each condition was, none
    /// where it was not evaluated, and the outcome.
    fn vector(&self, offset: usize) -> (Vec<Option<bool>>, bool) {
        let outcome = offset & 1 == 1;
        if self.width == 1 {
            return (vec![Some(outcome)], outcome);
        }
        let mut mask = offset >> 1;
        let values = (0..self.width)
            .map(|_| {
                let digit = mask % 3;
                mask /= 3;
                (digit != 0).then_some(digit == 2)
            })
            .collect();
        (values, outcome)
    }
}

impl SlotLayout {
    fn read(bytes: &[u8]) -> Result<Self, PythonEvidenceError> {
        let invalid = |reason: String| PythonEvidenceError::InvalidTransport {
            file: SLOT_LAYOUT_NAME.into(),
            reason,
        };
        let mut layout: Self =
            serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
        if layout.digest.len() < 16 || !layout.digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid("the layout digest is not hex".into()));
        }
        // Regions follow the obligations back to back, in slot order, and end
        // where the slot does: a byte stands for exactly one thing.
        let mut cursor = layout.header + layout.ids.len();
        for decision in &layout.decisions {
            if decision.start != cursor
                || decision.width == 0
                || decision.width > SLOT_MAX_REGION_WIDTH
            {
                return Err(invalid(format!(
                    "decision {} has no valid region",
                    decision.id
                )));
            }
            if decision
                .logical
                .iter()
                .flat_map(|logical| {
                    logical
                        .previous_leaves
                        .iter()
                        .chain(&logical.operand_leaves)
                })
                .any(|leaf| *leaf >= decision.width)
            {
                return Err(invalid(format!(
                    "decision {} names a condition it lacks",
                    decision.id
                )));
            }
            cursor += decision.region_bytes();
        }
        if cursor != layout.bytes || layout.header < 16 {
            return Err(invalid("the regions do not fill the slot".into()));
        }
        // A head is a statement's byte; what it implies is an obligation's
        // byte or a region's, never another head.
        let id_end = layout.header + layout.ids.len();
        for (head, implied) in &layout.implied {
            if *head < layout.header
                || *head >= id_end
                || implied
                    .iter()
                    .any(|byte| *byte < layout.header || *byte >= layout.bytes || *byte == *head)
            {
                return Err(invalid(format!(
                    "byte {head} implies bytes outside the slot"
                )));
            }
        }
        layout.implied_at = vec![0; layout.bytes];
        for ((head, _), at) in layout.implied.iter().zip(1..) {
            layout.implied_at[*head] = at;
        }
        let mut implied = layout.implied.iter().flat_map(|(_, implied)| implied);
        if implied.any(|byte| layout.implied_at[*byte] != 0) {
            return Err(invalid("an implied byte implies others".into()));
        }
        Ok(layout)
    }

    fn tag(&self) -> Vec<u8> {
        (0..8)
            .map(|index| {
                u8::from_str_radix(&self.digest[index * 2..index * 2 + 2], 16).unwrap_or(0)
            })
            .collect()
    }

    /// A slot's bytes as the record a harvest would have written from them.
    fn records(&self, name: &str, contents: &[u8]) -> Result<Option<Record>, PythonEvidenceError> {
        let invalid = |reason: &str| PythonEvidenceError::InvalidTransport {
            file: name.into(),
            reason: reason.into(),
        };
        let tag = contents
            .get(8..16)
            .ok_or_else(|| invalid("slot header is missing"))?;
        // Its process closed it after a final harvest: whatever a thread wrote
        // after that belongs to no test.
        if tag.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        if tag != self.tag().as_slice() {
            return Err(invalid("slot was written for another layout"));
        }
        if contents.len() != self.bytes {
            return Err(invalid("slot size does not match the layout"));
        }
        // Before the tag read above, so there.
        let context = checked_u64(contents, 0);
        let mut decoded = Vec::new();
        self.marks(&contents[self.header..], self.header, &mut decoded)
            .map_err(invalid)?;
        Ok(slot_record(context, decoded))
    }

    /// A harvest of one context's slot, read as a slot holding those bytes
    /// is: the context, then the slot's blocks with a set byte in them, each
    /// after its place, or `whole`: all of it from its first set byte on;
    /// `compressed` or as they are.
    fn harvest(
        &self,
        payload: &[u8],
        (whole, compressed): (bool, bool),
    ) -> Result<Option<Record>, &'static str> {
        let (context, blocks) = payload
            .split_first_chunk::<8>()
            .ok_or("a harvest names no context")?;
        let decompressed = compressed.then(|| self.decompressed(blocks)).transpose()?;
        let blocks = decompressed.as_deref().unwrap_or(blocks);
        let mut decoded = Vec::new();
        let block = if whole { self.bytes } else { HARVEST_BLOCK };
        blocks.chunks(4 + block).try_for_each(|block| {
            let (start, bytes) = block
                .split_first_chunk::<4>()
                .ok_or("a harvest's block has no place")?;
            let start = u32::from_le_bytes(*start) as usize;
            if start < self.header || start + bytes.len() > self.bytes {
                return Err("a harvest's block lies outside the layout");
            }
            self.marks(bytes, start, &mut decoded)
        })?;
        Ok(slot_record(u64::from_le_bytes(*context), decoded))
    }

    fn decompressed(&self, compressed: &[u8]) -> Result<Vec<u8>, &'static str> {
        // No more than every block of the slot with its place, and a byte
        // to tell when there is.
        let most = self.bytes + (self.bytes / HARVEST_BLOCK + 1) * 4;
        let mut blocks = Vec::new();
        flate2::read::ZlibDecoder::new(compressed)
            .take(most as u64 + 1)
            .read_to_end(&mut blocks)
            .map_err(|_| "a harvest does not decompress")?;
        Ok(blocks)
    }

    /// What the set bytes of a slot stand for, from `start` on.
    fn marks(&self, bytes: &[u8], start: usize, into: &mut Vec<u32>) -> Result<(), &'static str> {
        bytes
            .iter()
            .zip(start..)
            .filter(|(byte, _)| **byte != 0)
            .try_for_each(|(byte, index)| {
                self.decode(index, into);
                (*byte == 1)
                    .then_some(())
                    .ok_or("slot byte is neither 0 nor 1")
            })
    }

    /// What one set byte stands for, with what the layout says it implies.
    fn decode(&self, index: usize, into: &mut Vec<u32>) {
        into.push((index - self.header) as u32);
        if let Some(at) = self.implied_at[index].checked_sub(1) {
            let (_, implied) = &self.implied[at as usize];
            into.extend(implied.iter().map(|byte| (byte - self.header) as u32));
        }
    }
}

/// What a slot's set bytes stand for as a record, where any was set.
fn slot_record(context: u64, positions: Vec<u32>) -> Option<Record> {
    (!positions.is_empty()).then_some(Record::SlotHits {
        ctx: context,
        positions,
    })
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

/// A field of a header whose length was checked: it cannot run past it.
fn checked_u32(bytes: &[u8], offset: usize) -> u32 {
    transport_u32(bytes, offset).expect("the header was checked to hold this field")
}

fn checked_u64(bytes: &[u8], offset: usize) -> u64 {
    transport_u64(bytes, offset).expect("the header was checked to hold this field")
}

fn align_transport(value: usize) -> Option<usize> {
    value.checked_add(7).map(|value| value & !7)
}

/// A transport's records, in order, with its slots' leftovers after them:
/// what reading one process's evidence needs nothing else of the run for,
/// so many are parsed at once.
struct ParsedTransport {
    pid: u64,
    records: Vec<(usize, Record)>,
}

/// A frame's number, checksum and payload.
type Frame<'a> = (usize, u32, &'a [u8]);

/// What a frame holds: none where a harvest found nothing.
fn frame_record(
    (_, checksum, payload): &Frame<'_>,
    layout: Option<&SlotLayout>,
) -> Result<Option<Record>, String> {
    if crc32fast::hash(payload) != *checksum {
        return Err("payload checksum does not match".into());
    }
    // A record is JSON but for a harvest, which begins with how it is
    // written.
    let (harvest, written) = match payload {
        [0, harvest @ ..] => (harvest, (false, true)),
        [1, harvest @ ..] => (harvest, (false, false)),
        [2, harvest @ ..] => (harvest, (true, false)),
        [3, harvest @ ..] => (harvest, (true, true)),
        _ => {
            return crate::recorded_json::from_slice(payload)
                .map(Some)
                .map_err(|error| error.to_string());
        }
    };
    layout
        .ok_or("a harvest arrived without the run's slot layout")
        .and_then(|layout| layout.harvest(harvest, written))
        .map_err(str::to_owned)
}

/// What of a transport was read while its process still wrote it.
#[derive(Debug)]
struct ReadAhead {
    /// Where the first frame begins that was not.
    cursor: usize,
    frames: usize,
    records: Vec<(usize, Record)>,
}

const NOTHING_READ: ReadAhead = ReadAhead {
    cursor: TRANSPORT_HEADER_SIZE,
    frames: 0,
    records: Vec::new(),
};

impl ReadAhead {
    /// Reads the frames that are whole by now. The one that is not, or cannot
    /// be read, is left to who reads the transport when its process has ended.
    fn go_on(&mut self, path: &Path, layout: Option<&SlotLayout>) -> std::io::Result<()> {
        // Read, not mapped: Windows lets nobody resize a file that is.
        let mut file = std::fs::File::open(path)?;
        let mut length = AHEAD_PIECE;
        while self.cursor < AHEAD_MOST {
            let mut piece = Vec::new();
            file.seek(std::io::SeekFrom::Start(self.cursor as u64))?;
            Read::by_ref(&mut file)
                .take(length as u64)
                .read_to_end(&mut piece)?;
            let mut at = 0;
            while let Ok(Some((frame, next))) = transport_frame(&piece, at, self.frames + 1) {
                let Ok(record) = frame_record(&frame, layout) else {
                    return Ok(());
                };
                self.frames += 1;
                self.records
                    .extend(record.map(|record| (self.frames, record)));
                self.cursor += next - at;
                at = next;
            }
            // A piece can end inside a frame, or before the first one does.
            let longer = length == AHEAD_PIECE && piece.len() == length && piece[0] == 1;
            if at == 0 && !longer {
                break;
            }
            length = if at == 0 { AHEAD_FRAME } else { AHEAD_PIECE };
        }
        Ok(())
    }
}

/// How much of a transport is read at a time, and how much if a frame is
/// longer: the longest there is.
const AHEAD_PIECE: usize = 1 << 16;
const AHEAD_FRAME: usize = TRANSPORT_MAX_RECORD_SIZE + 64;
/// What is read before the tests end is held while they run: of a long
/// transport, and of many, the rest is left for after.
const AHEAD_MOST: usize = 1 << 26;
const AHEAD_TRANSPORTS: usize = 16;

/// The evidence of a run, read while its tests still run and other cores have
/// nothing to do. A frame is committed once and never changed, so what was
/// read ahead is what would be read when they have ended.
#[derive(Debug, Default)]
pub struct Ahead {
    layout: Option<(Vec<u8>, SlotLayout)>,
    transports: BTreeMap<String, ReadAhead>,
}

impl Ahead {
    /// Reads what the processes of the run have written by now.
    fn look(&mut self, directory: &Path) {
        if self.layout.is_none() {
            let bytes = std::fs::read(directory.join(SLOT_LAYOUT_NAME)).unwrap_or_default();
            self.layout = SlotLayout::read(&bytes).ok().map(|layout| (bytes, layout));
        }
        if self.transports.len() < AHEAD_TRANSPORTS {
            let entries = std::fs::read_dir(directory).into_iter().flatten().flatten();
            let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
            for name in names.filter(|name| name.ends_with(".mmap")) {
                self.transports.entry(name).or_insert(NOTHING_READ);
            }
        }
        let layout = self.layout.as_ref().map(|(_, layout)| layout);
        for (name, read) in self.transports.iter_mut().take(AHEAD_TRANSPORTS) {
            // One that cannot be read now is read later, or refused then.
            let _ = read.go_on(&directory.join(name), layout);
        }
    }

    /// The layout `bytes` say, which is read already if they are the same.
    fn layout(&mut self, bytes: &[u8]) -> Result<SlotLayout, PythonEvidenceError> {
        match self.layout.take() {
            Some((read, layout)) if read == bytes => Ok(layout),
            other => {
                // What was read by another layout means something else.
                if other.is_some() {
                    self.transports.clear();
                }
                SlotLayout::read(bytes)
            }
        }
    }
}

/// [`Ahead`], reading until it is stopped or dropped.
pub(crate) struct ReadingAhead {
    running: std::sync::mpsc::Sender<()>,
    thread: crate::threads::Thread<Ahead>,
}

impl ReadingAhead {
    pub(crate) fn of(directory: PathBuf) -> Self {
        const PAUSE: std::time::Duration = std::time::Duration::from_millis(50);
        let (running, stopped) = std::sync::mpsc::channel::<()>();
        let thread = crate::threads::spawn(move || {
            let mut ahead = Ahead::default();
            while stopped.recv_timeout(PAUSE) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                ahead.look(&directory);
            }
            ahead
        });
        Self { running, thread }
    }

    pub(crate) fn stop(self) -> Ahead {
        drop(self.running);
        self.thread.join().unwrap_or_else(crate::threads::rethrow)
    }
}

/// The transport's whole frames after those that were `read`, and what is
/// wrong with the one after them.
fn transport_frames<'a>(
    contents: &'a [u8],
    read: &ReadAhead,
) -> (Vec<Frame<'a>>, Result<(), &'static str>) {
    let mut frames = Vec::new();
    let mut cursor = read.cursor;
    let ended = loop {
        match transport_frame(contents, cursor, read.frames + frames.len() + 1) {
            Ok(Some((frame, next))) => {
                frames.push(frame);
                cursor = next;
            }
            Ok(None) => break Ok(()),
            Err(reason) => break Err(reason),
        }
    };
    (frames, ended)
}

/// The frame at `cursor`, and where the next one begins; none where no frame was committed there.
fn transport_frame(
    contents: &[u8],
    cursor: usize,
    number: usize,
) -> Result<Option<(Frame<'_>, usize)>, &'static str> {
    // Payload bytes can exist after a killed writer, but an absent commit
    // byte makes that frame and every later zeroed frame inert.
    if cursor + TRANSPORT_RECORD_HEADER_SIZE > contents.len() || contents[cursor] == 0 {
        return Ok(None);
    }
    if contents[cursor] != 1
        || contents[cursor + 1..cursor + 4] != [0, 0, 0]
        || contents[cursor + 12..cursor + 16] != [0, 0, 0, 0]
    {
        return Err("commit marker or reserved bytes are invalid");
    }
    let length = checked_u32(contents, cursor + 4) as usize;
    if length == 0 || length > TRANSPORT_MAX_RECORD_SIZE {
        return Err("payload length is outside the transport bound");
    }
    let payload_start = cursor + TRANSPORT_RECORD_HEADER_SIZE;
    let payload_end = payload_start
        .checked_add(length)
        .filter(|end| *end <= contents.len())
        .ok_or("payload extends past the mapped file")?;
    let next_cursor = align_transport(payload_end)
        .filter(|end| *end <= contents.len())
        .ok_or("aligned frame extends past the mapped file")?;
    if contents[payload_end..next_cursor]
        .iter()
        .any(|byte| *byte != 0)
    {
        return Err("frame padding is not zero");
    }
    let checksum = checked_u32(contents, cursor + 8);
    let payload = &contents[payload_start..payload_end];
    Ok(Some(((number, checksum, payload), next_cursor)))
}

fn parse_transport(
    name: &str,
    contents: &[u8],
    slots: &[(String, Mmap)],
    layout: Option<&SlotLayout>,
    read: &ReadAhead,
) -> Result<ParsedTransport, PythonEvidenceError> {
    let invalid_transport = |reason: &str| PythonEvidenceError::InvalidTransport {
        file: name.into(),
        reason: reason.into(),
    };
    let version = transport_u32(contents, 8);
    if contents.len() < TRANSPORT_HEADER_SIZE
        || contents.get(..8) != Some(TRANSPORT_MAGIC.as_slice())
        || version != Some(TRANSPORT_VERSION)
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
        return Err(PythonEvidenceError::DroppedRecords {
            file: name.into(),
            count: dropped,
        });
    }
    let transport_pid = checked_u64(contents, 32);
    if transport_pid == 0 {
        return Err(invalid_transport("process id is missing"));
    }
    let invalid_record = |line: usize, reason: &str| PythonEvidenceError::InvalidRecord {
        file: name.into(),
        line,
        reason: reason.into(),
    };
    // Each frame is read on its own, side by side: a suite in one process
    // leaves tens of thousands. An error is that of the first frame with one.
    let (frames, ended) = transport_frames(contents, read);
    let record = |frame: &Frame<'_>| {
        frame_record(frame, layout).map_err(|reason| invalid_record(frame.0, &reason))
    };
    let mut records = Vec::with_capacity(frames.len());
    let mut record_index = read.frames + frames.len();
    frames
        .iter()
        .zip(crate::threads::parallel_map(&frames, record))
        .try_for_each(|((line, ..), record)| {
            records.extend(record?.map(|record| (*line, record)));
            Ok::<_, PythonEvidenceError>(())
        })?;
    ended.map_err(|reason| invalid_record(record_index + 1, reason))?;
    // What the process's slots still held when it ended: after every record
    // of its transport, as the harvest it never reached would have been.
    for (slot, slot_contents) in slots {
        let layout = layout.ok_or_else(|| PythonEvidenceError::InvalidTransport {
            file: slot.clone(),
            reason: "a slot was left without the run's slot layout".into(),
        })?;
        if let Some(record) = layout.records(slot, slot_contents)? {
            record_index += 1;
            records.push((record_index, record));
        }
    }
    Ok(ParsedTransport {
        pid: transport_pid,
        records,
    })
}

/// A parsed transport's records applied to the run's evidence, in order.
fn apply_transport(
    name: &str,
    parsed: ParsedTransport,
    run_id: &str,
    evidence: &mut Evidence,
) -> Result<(), PythonEvidenceError> {
    let transport_pid = parsed.pid;
    let mut contexts = BTreeMap::<u64, Identity>::new();
    // What each call phase recorded so far, kept until its first assertion
    // marker moves it to the phase's assertion identity.
    let mut before_assertion = BTreeMap::<u64, Observations>::new();
    let mut process_worker: Option<String> = None;
    let mut apply = |line_number: usize, record: Record| -> Result<(), PythonEvidenceError> {
        let invalid = |reason: &str| PythonEvidenceError::InvalidRecord {
            file: name.into(),
            line: line_number,
            reason: reason.into(),
        };
        match record {
            Record::Process {
                v,
                run,
                pid,
                worker,
                python,
                ..
            } => {
                if v != PYTHON_EVIDENCE_VERSION {
                    return Err(PythonEvidenceError::UnsupportedVersion(v));
                }
                if run != run_id {
                    return Err(PythonEvidenceError::RunMismatch {
                        expected: run_id.into(),
                        actual: run,
                    });
                }
                if pid != transport_pid {
                    return Err(invalid("process record does not match the transport owner"));
                }
                let supported = python
                    .split('.')
                    .take(2)
                    .map(|part| part.parse::<u32>().ok())
                    .collect::<Option<Vec<_>>>()
                    // The runtime measures 3.9 and newer and refuses to
                    // install on anything older.
                    .is_some_and(|parts| parts.len() == 2 && (parts[0], parts[1]) >= (3, 9));
                if !supported {
                    return Err(PythonEvidenceError::UnsupportedPython(python));
                }
                evidence.interpreters += 1;
                evidence.python_versions.insert(python);
                process_worker = Some(worker);
            }
            Record::Worker { worker } => process_worker = Some(worker),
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
                    return Err(invalid("unknown pytest phase"));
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
                if !matches!(runner.as_str(), PYTEST_RUNNER | UNITTEST_RUNNER) {
                    return Err(invalid("unknown Python test runner"));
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
            // An empty record names no phase evidence: it must not make one.
            // (Slot hits are made only from a slot that had some.)
            Record::Hits { ids, .. } if ids.is_empty() => {}
            Record::SlotHits { ctx, positions } => {
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before.slot_hits.extend(&positions);
                }
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .slot_hits
                .extend(positions);
            }
            Record::Decs { v, .. } if v.is_empty() => {}
            Record::Hits { ctx, ids } => {
                if let Some(before) = before_assertion.get_mut(&ctx) {
                    before.hits.extend(ids.iter().cloned());
                }
                // One lookup of the phase for the record, not one per hit.
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .hits
                .extend(ids);
            }
            Record::Dec { ctx, id, v, o } => {
                let (values, outcome) = decision_vector(&v, o).map_err(invalid)?;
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
            Record::Decs { ctx, v: vectors } => {
                let mut before = before_assertion.get_mut(&ctx);
                let observed = observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?;
                // An empty record is passed over above.
                vectors.into_iter().try_for_each(|(id, v, o)| {
                    let (values, outcome) = decision_vector(&v, o).map_err(invalid)?;
                    if let Some(before) = before.as_mut() {
                        before
                            .vectors
                            .entry(id.clone())
                            .or_default()
                            .insert((values.clone(), outcome));
                    }
                    observed
                        .vectors
                        .entry(id)
                        .or_default()
                        .insert((values, outcome));
                    Ok::<_, PythonEvidenceError>(())
                })?;
            }
            Record::Cmp { ctx, id, o } => {
                observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .comparisons
                .entry(id)
                .or_default()
                .insert(o);
            }
            Record::Cmps { ctx, v } => {
                let comparisons = &mut observations(
                    evidence,
                    &contexts,
                    process_worker.as_deref(),
                    ctx,
                    name,
                    line_number,
                )?
                .comparisons;
                for (id, outcome) in v {
                    comparisons.entry(id).or_default().insert(outcome);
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
                    asserted.slot_hits.extend(before.slot_hits);
                    for (id, vectors) in before.vectors {
                        asserted.vectors.entry(id).or_default().extend(vectors);
                    }
                }
            }
            Record::Limitation {
                id,
                reason,
                file,
                obligation,
            } => {
                // Thousands of interpreters may report the same limitation.
                // Deduplicate before expanding file-wide obligations, while
                // retaining each affected file and obligation independently.
                evidence
                    .limitations
                    .entry((id.clone(), file.clone(), obligation.clone()))
                    .or_insert(RuntimeLimitation {
                        id,
                        reason,
                        file,
                        obligation,
                    });
            }
            Record::Exit { .. } => {}
        }
        Ok(())
    };
    parsed
        .records
        .into_iter()
        .try_for_each(|(line_number, record)| apply(line_number, record))
}

fn observations<'a>(
    evidence: &'a mut Evidence,
    contexts: &BTreeMap<u64, Identity>,
    process_worker: Option<&str>,
    context: u64,
    file: &str,
    line: usize,
) -> Result<&'a mut Observations, PythonEvidenceError> {
    if context == 0 {
        return Ok(evidence
            .background
            .entry(process_worker.unwrap_or("main").to_owned())
            .or_default());
    }
    let identity = contexts
        .get(&context)
        .ok_or(PythonEvidenceError::UnknownContext {
            file: file.into(),
            line,
            context,
        })?;
    Ok(evidence.per_identity.entry(identity.clone()).or_default())
}

/// Python is observed through probes compiled into each measured module as it
/// is imported, from the obligations the plan derived from the source.
pub fn python_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "python".into(),
        variant: "python-owned-probes".into(),
        name: PYTHON_FRONTEND_VERSION.into(),
        completeness_meaning: "Every statement, function, decision vector, loop, short-circuit, match and exception-flow obligation Supercov derived from the source was observed through probes compiled into the code at import, with exact test identity; the declared runtime limitations remain separate.".into(),
        measured: vec![
            "executable statements, each by a probe placed before it".into(),
            "function and lambda entry".into(),
            "boolean decision vectors with masking MC/DC, each condition's value taken as the program evaluated it".into(),
            "for-loop and comprehension zero-versus-entered iteration".into(),
            "logical and/or short-circuit alternatives".into(),
            "match case selection and guards".into(),
            "try completion, handler selection and exception propagation".into(),
            "pytest and unittest worker, test, retry and setup/call/teardown phase identity".into(),
            "evidence a test recorded before its first assertion, linked to that assertion when the test passes".into(),
        ],
        not_measured: vec![
            "causal linkage to individual actions, or to any assertion after a test's first".into(),
            "code compiled from strings at runtime".into(),
            "measured modules imported before Supercov installed, or compiled past the import system; the run names each as a limitation".into(),
            "causal test context for raw _thread or native-extension-created threads".into(),
            "child coverage outside subprocess.Popen and multiprocessing adapters".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

fn phase_id(run: &str, identity: &Identity) -> String {
    stable_id(
        "python-phase",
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
        test_key: stable_id("python-test", &[worker, test]),
        retry,
        attempt_id: stable_id("python-attempt", &[run, worker, test, &retry.to_string()]),
    }
}

struct ManifestIndex<'a> {
    points: crate::interned::FastSet<&'a str>,
    alternatives: crate::interned::FastSet<&'a str>,
    decisions: crate::interned::FastMap<&'a str, &'a DecisionMeta>,
    lines: BTreeMap<&'a str, (&'a str, usize)>,
    files: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> ManifestIndex<'a> {
    fn new(manifest: &'a CoverageManifest) -> Self {
        let mut lines = BTreeMap::new();
        for point in &manifest.points {
            lines.insert(point.id.as_str(), (point.file.as_str(), point.line));
        }
        for decision in &manifest.decisions {
            lines.insert(
                decision.id.as_str(),
                (decision.file.as_str(), decision.line),
            );
        }
        for branch in &manifest.branches {
            lines.insert(branch.id.as_str(), (branch.file.as_str(), branch.line));
        }
        let mut files = BTreeMap::<&str, Vec<&str>>::new();
        for (id, (file, _)) in &lines {
            files.entry(*file).or_default().push(*id);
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
            files,
        }
    }
}

/// The run's own copy of a manifest and an index of it: neither waits for
/// what the tests recorded.
struct Indexed<'a> {
    index: ManifestIndex<'a>,
    manifest: CoverageManifest,
}

impl<'a> Indexed<'a> {
    fn new(manifest: &'a CoverageManifest) -> Self {
        Self {
            index: ManifestIndex::new(manifest),
            manifest: manifest.clone(),
        }
    }
}

/// What a slot's bytes stand for, worked out once for the run: every id they
/// name in order, each once, and which of them each position after the
/// header is or, for a decision's vector, implies. Phases name the same few
/// thousand over and over.
struct SlotIds<'a> {
    /// Every id a byte names, in order.
    ids: Arc<[String]>,
    /// Whether the manifest has each of `ids`.
    known: Vec<bool>,
    /// The obligation of each position before the regions, in `ids`.
    obligations: Vec<u32>,
    decisions: Vec<SlotDecisionIds<'a>>,
}

struct SlotDecisionIds<'a> {
    /// The region's first position after the header.
    start: usize,
    decision: &'a SlotDecision,
    /// Where the decision's id comes among the decisions' ids.
    order: usize,
    outcome_true: u32,
    outcome_false: u32,
    /// Each logical operator's `evaluated` and `short_circuit`.
    logical: Vec<(u32, u32)>,
}

impl<'a> SlotIds<'a> {
    fn new(layout: Option<&'a SlotLayout>, known: impl Fn(&str) -> bool) -> Self {
        let (header, obligations, decisions) = layout.map_or((0, &[][..], &[][..]), |layout| {
            (layout.header, &layout.ids[..], &layout.decisions[..])
        });
        let mut ids = obligations
            .iter()
            .chain(decisions.iter().flat_map(|decision| {
                [&decision.outcome_true, &decision.outcome_false]
                    .into_iter()
                    .chain(
                        decision
                            .logical
                            .iter()
                            .flat_map(|logical| [&logical.evaluated, &logical.short_circuit]),
                    )
            }))
            .map(String::as_str)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        let ranks = ids
            .iter()
            .enumerate()
            .map(|(rank, id)| (*id, rank as u32))
            .collect::<crate::interned::FastMap<_, _>>();
        let mut decision_ids = decisions
            .iter()
            .map(|decision| decision.id.as_str())
            .collect::<Vec<_>>();
        decision_ids.sort_unstable();
        Self {
            known: ids.iter().map(|id| known(id)).collect(),
            obligations: obligations.iter().map(|id| ranks[id.as_str()]).collect(),
            decisions: decisions
                .iter()
                .map(|decision| SlotDecisionIds {
                    start: decision.start - header,
                    decision,
                    order: decision_ids.partition_point(|id| *id < decision.id.as_str()),
                    outcome_true: ranks[decision.outcome_true.as_str()],
                    outcome_false: ranks[decision.outcome_false.as_str()],
                    logical: decision
                        .logical
                        .iter()
                        .map(|logical| {
                            (
                                ranks[logical.evaluated.as_str()],
                                ranks[logical.short_circuit.as_str()],
                            )
                        })
                        .collect(),
                })
                .collect(),
            ids: ids.into_iter().map(str::to_owned).collect(),
        }
    }

    /// The ids `positions` name or imply, and the decision vectors among
    /// them, each once and in order.
    fn read(&self, positions: &[u32]) -> (Vec<u32>, Vec<ObservedVector<'a>>) {
        let mut reached = Marks::new(positions.iter().max().map_or(0, |last| last + 1) as usize);
        positions
            .iter()
            .for_each(|position| reached.mark(*position));
        let mut hits = Marks::new(self.ids.len());
        let mut vectors = Vec::new();
        for position in reached.ordered() {
            let position = position as usize;
            if let Some(rank) = self.obligations.get(position) {
                hits.mark(*rank);
                continue;
            }
            let ids =
                &self.decisions[self.decisions.partition_point(|ids| ids.start <= position) - 1];
            let (values, outcome) = ids.decision.vector(position - ids.start);
            // What the runtime's harvest adds for a vector: the outcome hit,
            // and each logical operator's alternative the vector decided.
            hits.mark(if outcome {
                ids.outcome_true
            } else {
                ids.outcome_false
            });
            let evaluated = |leaves: &[usize]| leaves.iter().any(|leaf| values[*leaf].is_some());
            let logical = ids.decision.logical.iter().zip(&ids.logical);
            logical.for_each(|(logical, (right, short))| {
                if evaluated(&logical.operand_leaves) {
                    hits.mark(*right);
                } else if evaluated(&logical.previous_leaves) {
                    hits.mark(*short);
                }
            });
            vectors.push((ids.order, values, outcome, ids.decision));
        }
        vectors.sort_unstable_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
        let vectors = vectors
            .into_iter()
            .map(|(_, values, outcome, decision)| (decision.id.as_str(), values, outcome))
            .collect();
        (hits.ordered(), vectors)
    }
}

/// A decision's id with one vector it was observed with.
type ObservedVector<'a> = (&'a str, Vec<Option<bool>>, bool);

fn snapshot(
    index: &ManifestIndex<'_>,
    observations: &Observations,
    slots: &SlotIds<'_>,
    phase: &str,
) -> Result<RuntimeSnapshot, PythonEvidenceError> {
    let (ranks, mut vectors) = slots.read(&observations.slot_hits);
    // Refused at the first id the manifest does not know: the phase's
    // reported hits first, then its slots'.
    let unknown = observations
        .hits
        .iter()
        .map(String::as_str)
        .filter(|id| !index.points.contains(id) && !index.alternatives.contains(id))
        .chain(
            ranks
                .iter()
                .filter(|rank| !slots.known[**rank as usize])
                .map(|rank| slots.ids[*rank as usize].as_str()),
        )
        .next();
    if let Some(id) = unknown {
        return Err(PythonEvidenceError::UnknownObligation(id.to_owned()));
    }
    // In order already. A few phases report hits of their own beside: sorting
    // finds the runs and merges them.
    let hits = if observations.hits.is_empty() {
        Hits::at(&slots.ids, ranks)
    } else {
        let mut hits = ranks
            .iter()
            .map(|rank| slots.ids[*rank as usize].as_str())
            .chain(observations.hits.iter().map(String::as_str))
            .collect::<Vec<_>>();
        hits.sort_unstable();
        hits.dedup();
        hits.into_iter().map(str::to_owned).collect()
    };
    if !observations.vectors.is_empty() {
        vectors.extend(observations.vectors.iter().flat_map(|(id, observed)| {
            observed
                .iter()
                .map(|(values, outcome)| (id.as_str(), values.clone(), *outcome))
        }));
        vectors.sort_unstable();
        vectors.dedup();
    }
    let decisions = vectors
        .chunk_by_mut(|(id, ..), (next, ..)| id == next)
        .map(|vectors| {
            let id = vectors[0].0;
            let Some(meta) = index.decisions.get(id) else {
                return Err(PythonEvidenceError::UnknownObligation(id.to_owned()));
            };
            let expected = meta.conditions.len();
            if let Some((_, values, _)) = vectors
                .iter()
                .find(|(_, values, _)| values.len() != expected)
            {
                return Err(PythonEvidenceError::InvalidVector {
                    id: id.to_owned(),
                    expected,
                    actual: values.len(),
                });
            }
            let vectors = vectors.iter_mut().map(|(_, values, outcome)| McdcVector {
                values: std::mem::take(values),
                outcome: *outcome,
            });
            Ok(DecisionSnapshot {
                id: id.to_owned(),
                vectors: vectors.collect(),
            })
        })
        .collect::<Result<_, _>>()?;
    // One snapshot per phase: everything in it is that phase's, which the
    // snapshot says once rather than with an event per hit and vector.
    Ok(RuntimeSnapshot {
        decisions,
        hits,
        events: Vec::new(),
        logicals: Vec::new(),
        comparisons: observations
            .comparisons
            .iter()
            .map(
                |(id, outcomes)| crate::coverage_report::ComparisonSnapshot {
                    id: id.clone(),
                    outcomes: outcomes.iter().cloned().collect(),
                },
            )
            .collect(),
        phase_id: Some(phase.into()),
    })
}

/// One phase, however many times its runner reported it. pytest-subtests
/// reports every subtest under the same node id and `call` phase, so an
/// attempt carries several outcomes for the identity a phase id is derived
/// from; each became a phase of its own with the same id, and the run was
/// refused whole. The outcomes fold the way an attempt's do -- a failure
/// anywhere is the phase's, then a skip -- because that is what the phase
/// ended up doing, and the coverage recorded under that identity is one
/// phase's however the runner chose to narrate it.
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
pub struct PythonFrontendRun {
    pub declaration: FrontendRunDeclaration,
    pub request: CoverageReportRequest,
    pub tests: usize,
    pub interpreters: usize,
    pub python_versions: Vec<String>,
    /// The run's mutants, where it listed them as it measured
    /// (`SUPERCOV_MUTANTS=1`): archived as `mutants.json`.
    pub mutants: Option<crate::mutant_list::MutantsFile>,
}

impl PythonFrontendRun {
    pub fn archive_entries(&self) -> Vec<EvidenceArchiveEntry> {
        let model = PersistedCoverageModel::from_declaration(
            self.request
                .coverage_model
                .as_ref()
                .expect("Python frontend always declares a coverage model"),
        )
        .expect("Python coverage model is contract-valid");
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
        if let Some(mutants) = &self.mutants {
            entries.push(EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(mutants).expect("plain data serializes"),
            });
        }
        entries
    }
}

/// Join the runtime's evidence directory with the ahead-of-run manifest into
/// a protocol-conformant frontend run.
pub fn build_python_frontend_run(
    manifest: &CoverageManifest,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
    ahead: Ahead,
) -> Result<PythonFrontendRun, PythonEvidenceError> {
    let read = || {
        let mut evidence =
            read_evidence_directory_with(evidence_directory, run_id, &shared_slot_bytes, ahead)?;
        // A server the suite runs in its own process -- a live server a browser
        // or the test itself calls -- numbers the requests no test named: each
        // is the suite's test running then in that process, if only one was.
        let order = crate::served_tests::InProcess::new(&evidence.phase_starts);
        let by_time = credit_requests_by_time(&mut evidence, |_, transport, _, seq| {
            order.owner(transport, seq).cloned()
        });
        Ok::<_, PythonEvidenceError>((evidence, by_time))
    };
    let (indexed, read) = crate::threads::both(|| Indexed::new(manifest), read);
    let (evidence, by_time) = read?;
    let mut run = build_from_evidence(
        evidence,
        indexed,
        run_id,
        generated_at,
        test_exit_code,
        root,
    )?;
    mark_by_time(&mut run, &by_time);
    Ok(run)
}

pub use crate::served_tests::ServedTest;

/// The Python run of a server a browser suite drove: the server's evidence,
/// with each browser test's outcome as its runner reported it, under the
/// names that runner gave them.
pub fn build_python_server_run(
    manifest: &CoverageManifest,
    evidence_directory: &Path,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
    served: &[ServedTest],
) -> Result<PythonFrontendRun, PythonEvidenceError> {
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
        Indexed::new(manifest),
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
        if by_time.contains(&(test.worker.clone(), test.test_id.clone(), test.retry)) {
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

/// Say of each attempt credited with a request by time that it was.
fn mark_by_time(run: &mut PythonFrontendRun, by_time: &BTreeSet<(String, String, usize)>) {
    // `build_from_evidence` refuses a run with no test outcome.
    run.request.raw_results.iter_mut().for_each(|raw| {
        let Some(scope) = &raw.scope else { return };
        let key = (
            scope.worker_id.clone(),
            scope.test_id.clone(),
            raw.retry.unwrap_or(0),
        );
        // Every result `build_from_evidence` makes is exact until now.
        if by_time.contains(&key) {
            raw.attribution = crate::coverage_report::ATTRIBUTION_BY_TIME.into();
        }
    });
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
        into.slot_hits.extend(observations.slot_hits);
        for (id, vectors) in observations.vectors {
            into.vectors.entry(id).or_default().extend(vectors);
        }
        for (id, outcomes) in observations.comparisons {
            into.comparisons.entry(id).or_default().extend(outcomes);
        }
    }
    credited
}

fn build_from_evidence(
    evidence: Evidence,
    Indexed {
        index,
        mut manifest,
    }: Indexed<'_>,
    run_id: &str,
    generated_at: &str,
    test_exit_code: i32,
    root: &Path,
) -> Result<PythonFrontendRun, PythonEvidenceError> {
    if evidence.interpreters == 0 {
        return Err(PythonEvidenceError::NoInterpreter);
    }
    if evidence.outcomes.is_empty() {
        return Err(PythonEvidenceError::NoTests);
    }
    let Evidence {
        interpreters,
        python_versions,
        per_identity,
        background,
        outcomes,
        runners,
        test_files,
        test_tags,
        limitations,
        layout,
        ..
    } = evidence;
    let slots = SlotIds::new(layout.as_ref(), |id| {
        index.points.contains(id) || index.alternatives.contains(id)
    });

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
                snapshot(&index, observations, &slots, &phase_id(run_id, identity))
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
                        // What it holds the call phase holds too, and that
                        // phase was read above without a fault.
                        runtime.push(
                            take(identity)
                                .expect("an assertion's evidence reads as its call phase's did"),
                        );
                    }
                    Ok::<(), PythonEvidenceError>(())
                },
            )?;
            // A phase the runtime entered but pytest never reported (the worker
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
                // What the runner named, as the project names it. A dotted
                // module path or a pytest node id is not a path, so the old
                // derivation stays only as a fallback.
                test_file: test_file.clone(),
                title: test.rsplit("::").next().map(str::to_owned),
                retry: Some(retry),
                status: Some(status),
                // pytest's xfail is expected to fail, and passing it unexpectedly
                // is still a pass unless the mark is strict -- in which case pytest
                // reports the phase as failed and drops the mark. So only a phase
                // that did not pass carries the expectation; one that passed with
                // the mark on it (XPASS) is a passing test, as pytest counts it.
                expected_status: Some(
                    if outcomes
                        .iter()
                        .any(|(_, outcome, xfail)| *xfail && outcome != "passed")
                    {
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
                        source: PYTHON_FRONTEND_VERSION.into(),
                        tags,
                    }
                },
                role: "test".into(),
                attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
                phases,
                runtime,
                browser: Vec::new(),
                server: Vec::new(),
            });
            Ok::<(), PythonEvidenceError>(())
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
                Ok::<(), PythonEvidenceError>(())
            })?;
        // Only an outcome names a test's file, and this test reported none:
        // a pytest node id begins with it.
        let test_file = test.split("::").next().map(str::to_owned);
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(test.clone()),
            scope: Some(scope(run_id, &worker, &test, retry)),
            test: test.clone(),
            // What the runner named, as the project names it. A dotted
            // module path or a pytest node id is not a path, so the old
            // derivation stays only as a fallback.
            test_file: test_file.clone(),
            title: test.rsplit("::").next().map(str::to_owned),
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
                    source: PYTHON_FRONTEND_VERSION.into(),
                    tags,
                }
            },
            role: "test".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases,
            runtime,
            browser: Vec::new(),
            server: Vec::new(),
        });
    }
    // A background entry is made only to hold what was observed: the empty
    // records that name nothing are passed over before one is.
    for (worker, observations) in &background {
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
            test: "Python import, collection and background execution".into(),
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
                source: PYTHON_FRONTEND_VERSION.into(),
                tags: Vec::new(),
            },
            role: "background".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: vec![CoveragePhase {
                id: phase.clone(),
                kind: "background".into(),
                operation: "Python import and collection background".into(),
                source: None,
                caused_by_phase_id: None,
                started_at_ms: 0,
                ended_at_ms: Some(0),
                status: Some("passed".into()),
                error: None,
            }],
            runtime: vec![snapshot(&index, observations, &slots, &phase)?],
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
    // What any process was seen to run, to tell a file some process ran
    // unobserved from a file nothing observed at all: gathered for the first
    // file that asks, as most runs have none.
    let observed = std::cell::LazyCell::new(|| {
        raw_results
            .iter()
            .flat_map(|raw| raw.runtime.iter())
            .flat_map(|snapshot| snapshot.hits.iter())
            .collect::<crate::interned::FastSet<&str>>()
    });
    for limitation in limitations.values() {
        if let Some(obligation) = &limitation.obligation {
            if !index.lines.contains_key(obligation.as_str()) {
                return Err(PythonEvidenceError::UnknownObligation(obligation.clone()));
            }
            unmeasured.insert(obligation.clone());
        } else if let Some(file) = &limitation.file {
            // A code-object mapping failure or missing debug ranges prevents
            // every obligation in that source file from being observed. Mark
            // the whole file unmeasured instead of presenting its denominator
            // as ordinary uncovered code.
            //
            // An unobserved module is narrower: one process ran the file
            // without probes -- most often `python path/script.py`, which
            // CPython compiles outside the import system -- while every
            // process that imported it was measured. A project whose tests
            // both import its scripts and run them lost 43 files and six
            // points of line coverage when the direct run discarded the
            // imports' evidence. Such a file stays measured, a lower bound
            // the limitation still flags, unless nothing it ran was observed.
            let observed_elsewhere = limitation.id == "python-probes-unobserved-module"
                && index
                    .files
                    .get(file.as_str())
                    .is_some_and(|obligations| obligations.iter().any(|id| observed.contains(*id)));
            if !observed_elsewhere && let Some(obligations) = index.files.get(file.as_str()) {
                unmeasured.extend(obligations.iter().map(|id| (*id).to_owned()));
            }
        }
        let id = if limitation.file.is_some() || limitation.obligation.is_some() {
            stable_id(
                &limitation.id,
                &[
                    limitation.file.as_deref().unwrap_or_default(),
                    limitation.obligation.as_deref().unwrap_or_default(),
                ],
            )
        } else {
            limitation.id.clone()
        };
        if limitation_ids.insert(id.clone()) {
            let (file, line) = limitation
                .obligation
                .as_deref()
                .and_then(|id| {
                    index
                        .lines
                        .get(id)
                        .map(|(file, line)| ((*file).to_owned(), *line))
                })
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
            new_limitations.push(json!({
                "id": id,
                "code": limitation.id,
                "kind": "semantic-safety",
                "file": file,
                "line": line,
                "column": 0,
                "source": "",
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
    Ok(PythonFrontendRun {
        declaration: FrontendRunDeclaration {
            protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
            frontend_id: "python".into(),
            frontend_version: PYTHON_FRONTEND_VERSION.into(),
            language: "python".into(),
            structural_source: StructuralSource::OwnedProbes,
            runners: observed_runners
                .iter()
                .map(|runner| FrontendRunnerDeclaration {
                    runner: runner.clone(),
                    execution_model: if runner == UNITTEST_RUNNER {
                        ExecutionModel::SerialInProcess
                    } else {
                        ExecutionModel::ParallelContextPropagated
                    },
                    attribution: FrontendAttribution {
                        run: AttributionPrecision::Exact,
                        worker: AttributionPrecision::Exact,
                        test: AttributionPrecision::Exact,
                        retry: AttributionPrecision::Exact,
                        phase: AttributionPrecision::Exact,
                        action: AttributionPrecision::Unavailable,
                        // A server sees a browser test's requests, never
                        // its assertions, which run in the browser runner.
                        assertion: if python_runner(runner) {
                            AttributionPrecision::Exact
                        } else {
                            AttributionPrecision::Unavailable
                        },
                    },
                    limitations: if python_runner(runner) {
                        vec![FrontendLimitation {
                            id: format!("python-{runner}-action-linkage"),
                            scopes: vec![FrontendLimitationScope::Action],
                            reason: format!("{runner} exposes no general action lifecycle"),
                        }]
                    } else {
                        vec![FrontendLimitation {
                            id: format!("python-server-{runner}-linkage"),
                            scopes: vec![
                                FrontendLimitationScope::Action,
                                FrontendLimitationScope::Assertion,
                            ],
                            reason: format!(
                                "the server sees each {runner} test's requests, not its actions or assertions"
                            ),
                        }]
                    },
                })
                .collect(),
            structural_limitations,
        },
        request: CoverageReportRequest {
            run_id: run_id.into(),
            manifest,
            raw_results,
            generated_at: generated_at.into(),
            coverage_model: Some(python_coverage_model()),
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(test_exit_code)),
        },
        tests,
        interpreters,
        python_versions: python_versions.into_iter().collect(),
        mutants: None,
    })
}

/// A decision record's vector: a digit per condition (`0` not evaluated,
/// `1` false, `2` true) and the outcome, `0` or `1`. Ruby's records write
/// it the same way.
pub(crate) fn decision_vector(v: &str, o: u8) -> Result<(Vec<Option<bool>>, bool), &'static str> {
    let values = v
        .bytes()
        .map(|digit| match digit {
            b'0' => Ok(None),
            b'1' => Ok(Some(false)),
            b'2' => Ok(Some(true)),
            _ => Err("decision vector digits must be 0, 1 or 2"),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if values.is_empty() {
        return Err("decision vector digits must be 0, 1 or 2");
    }
    match o {
        0 => Ok((values, false)),
        1 => Ok((values, true)),
        _ => Err("decision outcome must be 0 or 1"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::{
        frontend_protocol::validate_frontend_report_request,
        python_instrumenter::build_python_obligations,
    };

    /// An attempt reported more than once keeps its worst outcome: a
    /// failure over a skip, a skip over a pass.
    #[test]
    fn outcomes_are_ranked_failure_skip_pass() {
        assert!(outcome_severity("error") > outcome_severity("skipped"));
        assert!(outcome_severity("skipped") > outcome_severity("passed"));
        assert_eq!(outcome_severity("rerun"), outcome_severity("failed"));
    }

    // A request that named no test is the test's that was running when it
    // came, if only one was: among those its process answered a request of,
    // where it answered any, and among every test otherwise.
    #[test]
    fn a_request_naming_no_test_is_the_only_running_tests() {
        let identity = |worker: &str, test: &str| Identity {
            worker: worker.into(),
            test: test.into(),
            retry: 0,
            phase: "call".into(),
        };
        // Each request also saw a value probe's outcome and a decision's
        // vector, which go where its hits go.
        let observed = |hit: &str| Observations {
            hits: BTreeSet::from([hit.to_owned()]),
            comparisons: BTreeMap::from([(hit.to_owned(), BTreeSet::from(["differs".to_owned()]))]),
            vectors: BTreeMap::from([(hit.to_owned(), BTreeSet::from([(vec![Some(true)], true)]))]),
            ..Observations::default()
        };
        let served = |worker: &str, test: &str, window: (i64, i64)| ServedTest {
            worker: worker.into(),
            test_id: test.into(),
            retry: 0,
            name: test.into(),
            title: test.into(),
            file: "tests/a.spec.js".into(),
            status: "passed".into(),
            expected_status: "passed".into(),
            provenance: TestProvenance::default(),
            window: Some(window),
            attempt_id: None,
        };
        // Two workers' tests at once; one server per worker, and one server
        // only a mock calls.
        let tests = [
            served("playwright:w0", "one", (100, 200)),
            served("playwright:w1", "two", (100, 200)),
            served("playwright:w1", "three", (300, 400)),
        ];
        let first = identity("supercov-request:a.mmap", "1");
        let late = identity("supercov-request:a.mmap", "2");
        let mocked = identity("supercov-request:b.mmap", "1");
        let alone = identity("supercov-request:b.mmap", "2");
        let mut evidence = Evidence {
            per_identity: BTreeMap::from([
                (first.clone(), observed("first")),
                (late.clone(), observed("late")),
                (mocked.clone(), observed("mocked")),
                (alone.clone(), observed("alone")),
            ]),
            requests: vec![
                (first, 150, 1, "a.mmap".into(), "main".into()),
                (late, 250, 2, "a.mmap".into(), "main".into()),
                (mocked, 150, 1, "b.mmap".into(), "main".into()),
                (alone, 350, 2, "b.mmap".into(), "main".into()),
            ],
            served_by: BTreeMap::from([(
                "a.mmap".to_owned(),
                BTreeSet::from([("playwright:w0".to_owned(), "one".to_owned(), 0)]),
            )]),
            ..Evidence::default()
        };
        let credited = credit_requests_by_time(&mut evidence, |evidence, transport, at, _| {
            crate::served_tests::owner(&tests, evidence.served_by.get(transport), at)
                .map(|test| (test.worker.clone(), test.test_id.clone(), test.retry))
        });
        assert_eq!(
            credited,
            BTreeSet::from([
                ("playwright:w0".to_owned(), "one".to_owned(), 0),
                ("playwright:w1".to_owned(), "three".to_owned(), 0),
            ])
        );
        let hits = |worker: &str, test: &str| {
            evidence
                .per_identity
                .get(&identity(worker, test))
                .map(|observations| observations.hits.clone())
                .unwrap_or_default()
        };
        // The worker's own test, though another ran meanwhile.
        assert_eq!(
            hits("playwright:w0", "one"),
            BTreeSet::from(["first".to_owned()])
        );
        assert!(
            evidence.per_identity[&identity("playwright:w0", "one")]
                .comparisons
                .contains_key("first")
        );
        assert!(
            evidence.per_identity[&identity("playwright:w0", "one")]
                .vectors
                .contains_key("first")
        );
        assert_eq!(
            hits("playwright:w1", "three"),
            BTreeSet::from(["alone".to_owned()])
        );
        // Between its tests, and while two ran with no process to choose by,
        // no test's: the background, and no request identity remains.
        assert_eq!(
            evidence.background["main"].hits,
            BTreeSet::from(["late".to_owned(), "mocked".to_owned()])
        );
        assert!(
            evidence
                .per_identity
                .keys()
                .all(|identity| !identity.worker.starts_with(REQUEST_WORKER))
        );
    }

    fn temporary(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "supercov-python-evidence-{}-{nonce}-{name}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Whatever was read while the tests ran, a run's evidence is the same.
    #[test]
    fn what_is_read_ahead_is_what_is_read_after() {
        let directory = temporary("ahead");
        let transport = directory.join("main.1.mmap");
        let layout = json!({
            "version": 1, "digest": "0123456789abcdef", "header": 16, "bytes": 18,
            "ids": ["a", "b"], "decisions": [],
        });
        let json = |value: serde_json::Value| serde_json::to_vec(&value).unwrap();
        let long = (0..9000)
            .map(|id| format!("point-{id}"))
            .collect::<Vec<_>>();
        let payloads = [
            json(
                json!({"t": "process", "v": 1, "run": "run-1", "pid": 1, "worker": "main", "python": "3.13.1", "executable": "", "argv": []}),
            ),
            json(
                json!({"t": "phase", "ctx": 1, "at": 1, "worker": "main", "test": "t", "retry": 0, "phase": "call"}),
            ),
            harvested(1, &[16, 0, 0, 0, 1]),
            harvested(1, &[]),
            json(json!({"t": "hits", "ctx": 1, "ids": long})),
            json(
                json!({"t": "outcome", "worker": "main", "test": "t", "retry": 0, "phase": "call", "outcome": "passed", "xfail": false, "runner": "pytest"}),
            ),
        ];
        let payloads = payloads.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let whole = transport_bytes(&payloads);
        // The first `frames` of them, in a file that has room for more.
        let first = |frames: usize| {
            let mut bytes = transport_bytes(&payloads[..frames]);
            bytes.resize(whole.len() + 2 * AHEAD_PIECE, 0);
            bytes
        };
        let read = |ahead: &Ahead| ahead.transports["main.1.mmap"].frames;
        let said = |ahead: Ahead| {
            let read = read_evidence_directory_with(&directory, "run-1", &shared_slot_bytes, ahead);
            format!("{:?}", read.unwrap())
        };

        let mut ahead = Ahead::default();
        ahead.look(&directory.join("none"));
        assert!(ahead.transports.is_empty());
        // A harvest waits for the layout it is read by.
        fs::write(&transport, first(3)).unwrap();
        ahead.look(&directory);
        assert_eq!(read(&ahead), 2);
        fs::write(directory.join("layout.json"), layout.to_string()).unwrap();
        ahead.look(&directory);
        assert_eq!(read(&ahead), 3);
        // A frame of which a part is there yet is not read: a short one, one
        // longer than what is read at a time, and one that ends the file.
        let at = transport_bytes(&payloads[..4]).len();
        for length in [first(4).len(), at + AHEAD_PIECE] {
            let mut torn = first(5);
            torn[at + AHEAD_PIECE / 2..].fill(0);
            torn.truncate(length);
            fs::write(&transport, torn).unwrap();
            ahead.look(&directory);
            assert_eq!(read(&ahead), 4);
        }
        let mut torn = first(4);
        torn[at] = 1;
        torn.truncate(at + 64);
        fs::write(&transport, torn).unwrap();
        ahead.look(&directory);
        assert_eq!(read(&ahead), 4);
        fs::write(&transport, first(6)).unwrap();
        ahead.look(&directory);
        ahead.look(&directory);
        assert_eq!(read(&ahead), 6);
        let after = said(Ahead::default());
        assert!(after.contains("point-8999") && after.contains("slot_hits: [0]"));
        assert_eq!(said(ahead), after);

        // Some of it, or none for a layout that is another now.
        let mut some = Ahead::default();
        fs::write(&transport, first(4)).unwrap();
        some.look(&directory);
        fs::write(&transport, first(6)).unwrap();
        assert_eq!(said(some), after);
        let mut other = Ahead::default();
        other.look(&directory);
        fs::write(directory.join("layout.json"), format!("{layout} ")).unwrap();
        assert_eq!(said(other), after);

        // Beside the tests.
        let beside = (0..100).find_map(|_| {
            let reading = ReadingAhead::of(directory.clone());
            std::thread::sleep(std::time::Duration::from_millis(100));
            Some(reading.stop()).filter(|ahead| !ahead.transports.is_empty())
        });
        assert_eq!(said(beside.unwrap()), after);
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn so_much_is_read_ahead_and_no_more() {
        let directory = temporary("ahead-most");
        let exit: &[u8] = br#"{"t":"exit","at":9}"#;
        for number in 0..AHEAD_TRANSPORTS + 2 {
            let name = format!("main.{number:02}.mmap");
            fs::write(directory.join(name), transport_bytes(&[exit])).unwrap();
        }
        let mut ahead = Ahead::default();
        ahead.look(&directory);
        let frames =
            |ahead: &Ahead| -> usize { ahead.transports.values().map(|read| read.frames).sum() };
        assert_eq!(AHEAD_TRANSPORTS, frames(&ahead));
        // One that is gone, and more that come.
        fs::remove_file(directory.join("main.00.mmap")).unwrap();
        ahead.look(&directory);
        assert_eq!(AHEAD_TRANSPORTS, frames(&ahead));

        let mut read = ReadAhead {
            cursor: AHEAD_MOST,
            ..NOTHING_READ
        };
        read.go_on(&directory.join("main.01.mmap"), None).unwrap();
        assert_eq!(read.frames, 0);
        fs::remove_dir_all(&directory).unwrap();
    }

    /// One transport in memory, a frame per payload.
    /// The slot layout a Python process maps is checked rule by rule, and so
    /// is every slot and harvest read against it.
    #[test]
    fn a_slot_layout_that_breaks_one_rule_is_refused_for_it() {
        use serde_json::{Value, json};
        let directory = std::env::temp_dir().join(format!(
            "supercov-slot-layout-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("layout.json");
        // A 16-byte header, two obligations at 16 and 17, then one decision of
        // two conditions whose 18 region bytes end the slot at 36.
        let valid = json!({
            "version": 1,
            "digest": "0123456789abcdef",
            "header": 16,
            "bytes": 36,
            "ids": ["a", "b"],
            "decisions": [{
                "start": 18, "width": 2, "id": "d",
                "outcomeTrue": "d:true", "outcomeFalse": "d:false",
                "logical": [{"evaluated": "l:e", "shortCircuit": "l:s", "previousLeaves": [0], "operandLeaves": [1]}]
            }],
            "implied": [[16, [18]]]
        });
        let read = |edit: &dyn Fn(&mut Value)| {
            let mut layout = valid.clone();
            edit(&mut layout);
            fs::write(&path, layout.to_string()).unwrap();
            match SlotLayout::read(&fs::read(&path).unwrap()) {
                Ok(_) => "accepted".to_owned(),
                Err(error) => error.to_string(),
            }
        };
        assert_eq!(read(&|_| {}), "accepted");
        type Edit = Box<dyn Fn(&mut Value)>;
        let cases: Vec<(&str, Edit)> = vec![
            (
                "digest is not hex",
                Box::new(|l| l["digest"] = json!("abc")),
            ),
            (
                "digest is not hex",
                Box::new(|l| l["digest"] = json!("0123456789abcdez")),
            ),
            (
                "has no valid region",
                Box::new(|l| l["decisions"][0]["start"] = json!(19)),
            ),
            (
                "has no valid region",
                Box::new(|l| l["decisions"][0]["width"] = json!(0)),
            ),
            (
                "has no valid region",
                Box::new(|l| l["decisions"][0]["width"] = json!(7)),
            ),
            (
                "names a condition it lacks",
                Box::new(|l| l["decisions"][0]["logical"][0]["operandLeaves"] = json!([2])),
            ),
            ("do not fill the slot", Box::new(|l| l["bytes"] = json!(40))),
            (
                "do not fill the slot",
                Box::new(|l| {
                    l["header"] = json!(8);
                    l["decisions"][0]["start"] = json!(10);
                    l["bytes"] = json!(28);
                    l["implied"] = json!([]);
                }),
            ),
            (
                "implies bytes outside the slot",
                Box::new(|l| l["implied"] = json!([[15, [18]]])),
            ),
            (
                "implies bytes outside the slot",
                Box::new(|l| l["implied"] = json!([[18, [19]]])),
            ),
            (
                "implies bytes outside the slot",
                Box::new(|l| l["implied"] = json!([[16, [15]]])),
            ),
            (
                "implies bytes outside the slot",
                Box::new(|l| l["implied"] = json!([[16, [36]]])),
            ),
            (
                "implies bytes outside the slot",
                Box::new(|l| l["implied"] = json!([[16, [16]]])),
            ),
            (
                "implies others",
                Box::new(|l| l["implied"] = json!([[16, [17]], [17, [18]]])),
            ),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
        // Slots and harvests read against the valid layout.
        fs::write(&path, valid.to_string()).unwrap();
        let layout = SlotLayout::read(&fs::read(&path).unwrap()).unwrap();
        let mut slot = vec![0u8; 36];
        assert!(
            layout.records("s", &slot).unwrap().is_none(),
            "a closed slot"
        );
        slot[8..16].copy_from_slice(&layout.tag());
        assert!(
            layout
                .records("s", &slot[..20])
                .unwrap_err()
                .to_string()
                .contains("slot size does not match")
        );
        let mut other = slot.clone();
        other[8] ^= 1;
        assert!(
            layout
                .records("s", &other)
                .unwrap_err()
                .to_string()
                .contains("another layout")
        );
        let mut wrong = slot.clone();
        wrong[16] = 2;
        assert!(
            layout
                .records("s", &wrong)
                .unwrap_err()
                .to_string()
                .contains("neither 0 nor 1")
        );
        assert!(
            layout
                .records("s", &slot[..4])
                .unwrap_err()
                .to_string()
                .contains("slot header is missing")
        );
        // A harvest in a transport is read against the layout too.
        let harvest = |payload: &[u8]| {
            parse_transport(
                "t",
                &transport_bytes(&[payload]),
                &[],
                Some(&layout),
                &NOTHING_READ,
            )
            .map(|parsed| parsed.records.len())
            .map_err(|error| error.to_string())
        };
        for (payload, reason) in [
            (b"\0\x01".to_vec(), "names no context"),
            (b"\0\x01\0\0\0\0\0\0\0{}".to_vec(), "does not decompress"),
            (harvested(1, &[16, 0]), "has no place"),
            (harvested(1, &[8, 0, 0, 0, 1]), "outside the layout"),
            (harvested(1, &[35, 0, 0, 0, 1, 0]), "outside the layout"),
            (harvested(1, &[16, 0, 0, 0, 2]), "neither 0 nor 1"),
        ] {
            let said = harvest(&payload).unwrap_err();
            assert!(said.contains(reason), "{reason}: {said}");
        }
        // One that is not compressed is read the same.
        assert_eq!(
            harvest(&[1, 1, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 0, 1]),
            Ok(1)
        );
        let said = harvest(&[1, 1, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 1]).unwrap_err();
        assert!(said.contains("outside the layout"), "{said}");
        // So is one of a small slot, which is written whole.
        let whole = [16, 0, 0, 0, 0, 1];
        assert_eq!(
            harvest(&[&[2, 1, 0, 0, 0, 0, 0, 0, 0][..], &whole].concat()),
            Ok(1)
        );
        let mut compressed = harvested(1, &whole);
        compressed[0] = 3;
        assert_eq!(harvest(&compressed), Ok(1));
        assert_eq!(harvest(&harvested(1, &[])), Ok(0));
        assert_eq!(harvest(&harvested(1, &[16, 0, 0, 0, 0, 1])), Ok(1));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A harvest as the runtime writes one: `blocks`, each after its place.
    fn harvested(context: u64, blocks: &[u8]) -> Vec<u8> {
        let mut compressed =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut compressed, blocks).unwrap();
        [
            &[0][..],
            &context.to_le_bytes(),
            &compressed.finish().unwrap(),
        ]
        .concat()
    }

    fn transport_bytes(payloads: &[&[u8]]) -> Vec<u8> {
        let capacity = payloads
            .iter()
            .fold(TRANSPORT_HEADER_SIZE, |cursor, payload| {
                align_transport(cursor + TRANSPORT_RECORD_HEADER_SIZE + payload.len()).unwrap()
            });
        let mut bytes = vec![0_u8; capacity];
        bytes[..8].copy_from_slice(TRANSPORT_MAGIC);
        bytes[8..12].copy_from_slice(&TRANSPORT_VERSION.to_le_bytes());
        bytes[12..16].copy_from_slice(&(TRANSPORT_HEADER_SIZE as u32).to_le_bytes());
        bytes[16..24].copy_from_slice(&(capacity as u64).to_le_bytes());
        bytes[32..40].copy_from_slice(&1_u64.to_le_bytes());
        let mut cursor = TRANSPORT_HEADER_SIZE;
        for payload in payloads {
            let start = cursor + TRANSPORT_RECORD_HEADER_SIZE;
            bytes[start..start + payload.len()].copy_from_slice(payload);
            bytes[cursor + 4..cursor + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes[cursor + 8..cursor + 12].copy_from_slice(&crc32fast::hash(payload).to_le_bytes());
            bytes[cursor] = 1;
            cursor = align_transport(start + payload.len()).unwrap();
        }
        bytes
    }

    #[test]
    fn a_damaged_transport_is_refused_with_what_is_wrong() {
        // A killed writer, a full disk or another process writing into the
        // evidence directory each leave a transport like one of these. Each
        // is refused, never read as evidence.
        let exit: &[u8] = br#"{"t":"exit","at":9}"#;
        let valid = transport_bytes(&[exit]);
        let read =
            |bytes: &[u8]| match parse_transport("main.1.mmap", bytes, &[], None, &NOTHING_READ) {
                Ok(_) => "accepted".to_owned(),
                Err(error) => error.to_string(),
            };
        assert_eq!(read(&valid), "accepted");
        // A transport its process never wrote to holds its header alone.
        assert_eq!(read(&transport_bytes(&[])), "accepted");
        // The first frame's header starts at 64, its payload at 80 and ends at
        // 99, and its padding runs to 104.
        let set = |at: usize, value: &[u8]| {
            let mut bytes = valid.clone();
            bytes[at..at + value.len()].copy_from_slice(value);
            bytes
        };
        let mut truncated = valid[..99].to_vec();
        truncated[16..24].copy_from_slice(&99_u64.to_le_bytes());
        for (bytes, reason) in [
            (set(0, b"X"), "header or version does not match"),
            (
                set(8, &99_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(16, &8_u64.to_le_bytes()),
                "declared capacity is outside the mapped file",
            ),
            (set(24, &3_u64.to_le_bytes()), "3"),
            (set(32, &0_u64.to_le_bytes()), "process id is missing"),
            (set(64, &[2]), "commit marker or reserved bytes are invalid"),
            (set(65, &[1]), "commit marker or reserved bytes are invalid"),
            (set(76, &[1]), "commit marker or reserved bytes are invalid"),
            (valid[..32].to_vec(), "header or version does not match"),
            (
                set(12, &1_u32.to_le_bytes()),
                "header or version does not match",
            ),
            (
                set(16, &u64::MAX.to_le_bytes()),
                "declared capacity is outside the mapped file",
            ),
            (
                set(68, &u32::MAX.to_le_bytes()),
                "payload length is outside the transport bound",
            ),
            (
                set(68, &0_u32.to_le_bytes()),
                "payload length is outside the transport bound",
            ),
            (
                set(68, &64_u32.to_le_bytes()),
                "payload extends past the mapped file",
            ),
            (truncated, "aligned frame extends past the mapped file"),
            (set(100, &[1]), "frame padding is not zero"),
            (
                set(72, &0_u32.to_le_bytes()),
                "payload checksum does not match",
            ),
            (transport_bytes(&[b"{not json"]), "key must be a string"),
            (
                transport_bytes(&[&harvested(1, &[])]),
                "a harvest arrived without the run's slot layout",
            ),
        ] {
            let said = read(&bytes);
            assert!(said.contains(reason), "{reason}: {said}");
        }
        // A frame whose commit byte never landed ends the transport there,
        // as a killed writer leaves it.
        let mut uncommitted = transport_bytes(&[exit, exit]);
        uncommitted[104] = 0;
        assert_eq!(read(&uncommitted), "accepted");
    }

    pub(crate) fn write_transport(path: &Path, records: &[serde_json::Value], dropped: u64) {
        write_transport_version(path, records, dropped, TRANSPORT_VERSION, None);
    }

    /// A transport of any version, checksummed as that version does -- or,
    /// with `corrupt`, with one payload's checksum deliberately wrong.
    fn write_transport_version(
        path: &Path,
        records: &[serde_json::Value],
        dropped: u64,
        version: u32,
        corrupt: Option<usize>,
    ) {
        let payloads = records
            .iter()
            .map(|record| match record.get("harvest") {
                Some(blocks) => harvested(
                    1,
                    &serde_json::from_value::<Vec<u8>>(blocks.clone()).unwrap(),
                ),
                None => serde_json::to_vec(record).unwrap(),
            })
            .collect::<Vec<_>>();
        let capacity = payloads
            .iter()
            .fold(TRANSPORT_HEADER_SIZE, |cursor, payload| {
                align_transport(cursor + TRANSPORT_RECORD_HEADER_SIZE + payload.len()).unwrap()
            })
            + 64;
        let mut bytes = vec![0_u8; capacity];
        bytes[..8].copy_from_slice(TRANSPORT_MAGIC);
        bytes[8..12].copy_from_slice(&version.to_le_bytes());
        bytes[12..16].copy_from_slice(&(TRANSPORT_HEADER_SIZE as u32).to_le_bytes());
        bytes[16..24].copy_from_slice(&(capacity as u64).to_le_bytes());
        bytes[24..32].copy_from_slice(&dropped.to_le_bytes());
        bytes[32..40].copy_from_slice(&1_u64.to_le_bytes());
        let mut cursor = TRANSPORT_HEADER_SIZE;
        for (index, payload) in payloads.into_iter().enumerate() {
            let payload_start = cursor + TRANSPORT_RECORD_HEADER_SIZE;
            let payload_end = payload_start + payload.len();
            bytes[payload_start..payload_end].copy_from_slice(&payload);
            bytes[cursor + 4..cursor + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            // Computed here, not through the reader's own function: a test of
            // which checksum a version means must not share the code under
            // test with the transport it writes.
            let expected = crc32fast::hash(&payload);
            let checksum = expected ^ u32::from(corrupt == Some(index));
            bytes[cursor + 8..cursor + 12].copy_from_slice(&checksum.to_le_bytes());
            bytes[cursor] = 1;
            cursor = align_transport(payload_end).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    // A path is only absolute in the platform's own spelling: "/project" is a
    // relative path on Windows, where an absolute one needs a drive. The
    // runtimes report whatever the interpreter loaded, so these fixtures have
    // to speak the host's dialect too.
    fn under(first: &str, rest: &str) -> String {
        let mut path = PathBuf::from(if cfg!(windows) {
            format!("C:\\{first}")
        } else {
            format!("/{first}")
        });
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            path.push(part);
        }
        path.to_string_lossy().into_owned()
    }

    fn assertion_sources(run: &PythonFrontendRun) -> Vec<String> {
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
    ) -> PythonFrontendRun {
        let source = "def f(a):\n    return a\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let mut outcome = json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false});
        if let Some(file) = outcome_file {
            outcome["file"] = json!(file);
        }
        let mut lines = vec![
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
            json!({"t":"assert","ctx":1}),
        ];
        lines.extend(sites.iter().cloned());
        lines.push(outcome);
        lines.push(json!({"t":"exit","at":9}));
        let directory = temporary(name);
        write_transport(&directory.join("main.1.mmap"), &lines, 0);
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(root),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        fs::remove_dir_all(directory).unwrap();
        run
    }

    const SLOT_DIGEST: &str = "0123456789abcdef0123456789abcdef";

    /// Two obligations and one two-condition decision `a or b`, whose
    /// logical branch is decided by the vector: a 16-byte header, two
    /// obligation bytes, then the decision's `2 * 3^2` region bytes.
    fn slot_layout() -> serde_json::Value {
        json!({
            "version": 2, "digest": SLOT_DIGEST, "header": 16, "bytes": 36,
            "ids": ["s1", "s2"],
            "decisions": [{
                "start": 18, "width": 2, "id": "d",
                "outcomeTrue": "d:true", "outcomeFalse": "d:false",
                "logical": [{"evaluated": "or:evaluated", "shortCircuit": "or:short",
                             "previousLeaves": [0], "operandLeaves": [1]}]
            }]
        })
    }

    /// A slot of `slot_layout` for `context`, with `set` bytes at 1.
    fn slot_bytes(context: u64, tag: Option<&str>, set: &[usize]) -> Vec<u8> {
        let mut bytes = vec![0_u8; 36];
        bytes[..8].copy_from_slice(&context.to_le_bytes());
        if let Some(tag) = tag {
            for index in 0..8 {
                bytes[8 + index] = u8::from_str_radix(&tag[index * 2..index * 2 + 2], 16).unwrap();
            }
        }
        for index in set {
            bytes[*index] = 1;
        }
        bytes
    }

    /// A process killed during a test's call phase: its transport declares the
    /// phase and nothing after it, and its slot holds what it observed.
    fn killed_process(name: &str, slot: &[u8]) -> PathBuf {
        let directory = temporary(name);
        write_transport(
            &directory.join("main.1.token.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.9.21","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
            ],
            0,
        );
        fs::write(directory.join("main.1.token.0.slot"), slot).unwrap();
        fs::write(
            directory.join("layout.json"),
            serde_json::to_vec(&slot_layout()).unwrap(),
        )
        .unwrap();
        directory
    }

    fn call_observations(evidence: &Evidence) -> Observations {
        evidence
            .per_identity
            .iter()
            .find(|(identity, _)| identity.phase == "call")
            .map(|(_, observations)| {
                // Slot hits named, as a snapshot names them.
                let slots = SlotIds::new(evidence.layout.as_ref(), |_| true);
                let (ranks, observed) = slots.read(&observations.slot_hits);
                let mut hits = observations.hits.clone();
                hits.extend(
                    ranks
                        .iter()
                        .map(|rank| slots.ids[*rank as usize].to_owned()),
                );
                let mut vectors = observations.vectors.clone();
                for (id, values, outcome) in observed {
                    vectors
                        .entry(id.to_owned())
                        .or_default()
                        .insert((values, outcome));
                }
                Observations {
                    hits,
                    slot_hits: Vec::new(),
                    vectors,
                    comparisons: observations.comparisons.clone(),
                }
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_killed_process_slot_is_read_as_its_last_records() {
        // s1 ran; `a or b` evaluated a false, then b true -- digits "12", mask
        // 1 + 2*3 = 7 -- and came out true: region byte 18 + 2*7 + 1.
        let directory = killed_process(
            "py-slot-killed",
            &slot_bytes(1, Some(SLOT_DIGEST), &[16, 18 + 15]),
        );
        let evidence = read_evidence_directory(&directory, "run-1").unwrap();
        let call = call_observations(&evidence);
        assert_eq!(
            call.hits.iter().cloned().collect::<Vec<_>>(),
            ["d:true", "or:evaluated", "s1"],
            "the obligation, and what the vector implies"
        );
        assert_eq!(
            call.vectors["d"],
            BTreeSet::from([(vec![Some(false), Some(true)], true)])
        );
        fs::remove_dir_all(directory).unwrap();
        // A slot whose context no phase of its process declared.
        let directory = killed_process("py-slot-unknown", &slot_bytes(7, Some(SLOT_DIGEST), &[16]));
        let unknown = read_evidence_directory(&directory, "run-1").err().unwrap();
        assert!(
            matches!(
                unknown,
                PythonEvidenceError::UnknownContext { context: 7, .. }
            ),
            "{unknown:?}"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_slot_hit_on_an_id_the_run_does_not_know_is_refused() {
        // The layout names a branch alternative the manifest has, and an id
        // it has not; a harvest of slot byte 17 hits the second, and the phase
        // is refused for it, as a reported hit of it is.
        let source = "def f(a):\n    if a:\n        return 1\n    return 2\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let alternative = obligations.manifest.branches[0].alternatives[0].id.clone();
        let directory = temporary("py-slot-unknown-id");
        write_transport(
            &directory.join("main.1.token.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.9.21","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"harvest":[17, 0, 0, 0, 1]}),
                json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            ],
            0,
        );
        let mut layout = slot_layout();
        layout["ids"] = json!([alternative, "nowhere-in-the-run"]);
        fs::write(
            directory.join("layout.json"),
            serde_json::to_vec(&layout).unwrap(),
        )
        .unwrap();
        let refused = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        );
        assert!(
            matches!(
                &refused,
                Err(PythonEvidenceError::UnknownObligation(id)) if id == "nowhere-in-the-run"
            ),
            "{:?}",
            refused.err()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_phase_s_slot_and_a_hit_it_reported_by_name_are_read_together() {
        // `if a` went one way by the slot's byte 17, and the other by name.
        let source = "def f(a):\n    if a:\n        return 1\n    return 2\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let alternatives = &obligations.manifest.branches[0].alternatives;
        let mut both = [alternatives[0].id.clone(), alternatives[1].id.clone()];
        let directory = temporary("py-slot-and-hit");
        write_transport(
            &directory.join("main.1.token.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.9.21","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"harvest":[17, 0, 0, 0, 1]}),
                json!({"t":"hit","ctx":1,"id":both[1]}),
                json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            ],
            0,
        );
        let mut layout = slot_layout();
        layout["ids"] = json!(["s1", both[0]]);
        let layout = serde_json::to_vec(&layout).unwrap();
        fs::write(directory.join("layout.json"), layout).unwrap();
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        let hits = run.request.raw_results.iter();
        let hits =
            hits.flat_map(|raw| raw.runtime.iter().flat_map(|snapshot| snapshot.hits.iter()));
        both.sort();
        assert_eq!(hits.collect::<Vec<_>>(), both);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_head_byte_is_read_with_the_bytes_it_stands_for() {
        // Byte 17 (s2) heads what bytes 16 (s1) and 18 + 2*7 + 1 (a vector
        // of d) stand for: the transform left those stores out because s2's
        // probe records them, and reading s2 reads them.
        let directory = temporary("py-slot-implied");
        write_transport(
            &directory.join("main.1.token.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.9.21","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"harvest":[17, 0, 0, 0, 1]}),
            ],
            0,
        );
        let mut layout = slot_layout();
        layout["implied"] = json!([[17, [16, 18 + 15]]]);
        fs::write(
            directory.join("layout.json"),
            serde_json::to_vec(&layout).unwrap(),
        )
        .unwrap();
        let evidence = read_evidence_directory(&directory, "run-1").unwrap();
        let call = call_observations(&evidence);
        assert_eq!(
            call.hits.iter().cloned().collect::<Vec<_>>(),
            ["d:true", "or:evaluated", "s1", "s2"]
        );
        assert_eq!(
            call.vectors["d"],
            BTreeSet::from([(vec![Some(false), Some(true)], true)])
        );
        // A byte may not imply a statement's own head, past the slot, or a
        // byte that implies others.
        for implied in [
            json!([[17, [17]]]),
            json!([[17, [36]]]),
            json!([[17, [16]], [16, [18]]]),
        ] {
            layout["implied"] = implied;
            fs::write(
                directory.join("layout.json"),
                serde_json::to_vec(&layout).unwrap(),
            )
            .unwrap();
            assert!(read_evidence_directory(&directory, "run-1").is_err());
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_slot_gone_since_the_listing_is_skipped_and_nothing_else_is() {
        // Between listing the evidence and reading it, a process that outlived
        // the test command can close. A slot it took back is skipped at either
        // step; a transport, or anything else, that goes missing is still an
        // error rather than evidence quietly lost.
        let directory = temporary("py-slot-vanished");
        let gone = directory.join("main.1.token.0.slot");
        assert!(
            entry_metadata("main.1.token.0.slot", &gone)
                .unwrap()
                .is_none()
        );
        assert!(map_slot(&gone).unwrap().is_none());
        assert!(entry_metadata("main.1.token.mmap", &directory.join("main.1.token.mmap")).is_err());
        assert!(entry_metadata("layout.json", &directory.join("layout.json")).is_err());
        fs::write(&gone, slot_bytes(1, Some(SLOT_DIGEST), &[16])).unwrap();
        assert!(
            entry_metadata("main.1.token.0.slot", &gone)
                .unwrap()
                .is_some()
        );
        assert!(map_slot(&gone).unwrap().is_some());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_slot_its_process_closed_is_not_counted() {
        // Close zeroes the tag after its final harvest; a daemon thread may
        // still have written after that, and nothing it wrote is a test's.
        let directory = killed_process("py-slot-closed", &slot_bytes(1, None, &[16]));
        let evidence = read_evidence_directory(&directory, "run-1").unwrap();
        assert!(call_observations(&evidence).hits.is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_slot_is_read_only_against_its_own_layout() {
        let other = "fedcba9876543210fedcba9876543210";
        let directory = killed_process("py-slot-foreign", &slot_bytes(1, Some(other), &[16]));
        assert!(matches!(
            read_evidence_directory(&directory, "run-1"),
            Err(PythonEvidenceError::InvalidTransport { .. })
        ));
        fs::remove_dir_all(directory).unwrap();

        // A byte that is neither set nor clear was not written by a probe.
        let directory = killed_process("py-slot-byte", &slot_bytes(1, Some(SLOT_DIGEST), &[]));
        let mut bytes = slot_bytes(1, Some(SLOT_DIGEST), &[]);
        bytes[17] = 7;
        fs::write(directory.join("main.1.token.0.slot"), bytes).unwrap();
        assert!(read_evidence_directory(&directory, "run-1").is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    /// A name in the evidence directory that is not UTF-8, or a shared slot
    /// not numbered, is no evidence file of Supercov's and is refused.
    #[cfg(unix)]
    #[test]
    fn an_evidence_name_supercov_never_writes_is_refused() {
        let directory = killed_process("py-odd-names", &slot_bytes(1, Some(SLOT_DIGEST), &[16]));
        fs::write(directory.join("stray.shm"), b"").unwrap();
        assert!(matches!(
            read_evidence_directory(&directory, "run-1"),
            Err(PythonEvidenceError::UnsafeEntry(name)) if name == "stray.shm"
        ));
        fs::remove_file(directory.join("stray.shm")).unwrap();
        // macOS names no file that is not UTF-8.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            fs::write(
                directory.join(std::ffi::OsStr::from_bytes(b"\xff.slot")),
                b"",
            )
            .unwrap();
            assert!(matches!(
                read_evidence_directory(&directory, "run-1"),
                Err(PythonEvidenceError::UnsafeEntry(name)) if name == "<non-utf8>"
            ));
        }
        fs::remove_dir_all(directory).unwrap();
    }

    /// A hit or decisions in a context no phase opened, and an obligation the
    /// manifest does not hold in any kind of phase -- one reported, one left
    /// without its outcome, one of a test that reported nothing, the
    /// background -- refuse the run.
    #[test]
    fn an_unknown_context_or_obligation_in_any_phase_refuses_the_run() {
        let obligations = build_python_obligations("m.py", "x = 1\n").unwrap();
        let process = json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]});
        let phase = |ctx: u64, test: &str, phase: &str| json!({"t":"phase","ctx":ctx,"at":5,"worker":"main","test":test,"retry":0,"phase":phase});
        let outcome = |phase: &str| json!({"t":"outcome","worker":"main","test":"t::a","retry":0,"phase":phase,"outcome":"passed","xfail":false});
        let unknown = |ctx: u64| json!({"t":"hit","ctx":ctx,"id":"py:unknown"});
        let exit = json!({"t":"exit","at":9});
        for (label, records, said) in [
            (
                "hit",
                vec![process.clone(), unknown(3), exit.clone()],
                "context 3",
            ),
            (
                "decisions",
                vec![
                    process.clone(),
                    json!({"t":"decs","ctx":3,"v":[["d", "21", 0]]}),
                    exit.clone(),
                ],
                "context 3",
            ),
            (
                "reported",
                vec![
                    process.clone(),
                    phase(1, "t::a", "call"),
                    unknown(1),
                    outcome("call"),
                    exit.clone(),
                ],
                "py:unknown",
            ),
            (
                "unreported phase",
                vec![
                    process.clone(),
                    phase(1, "t::a", "setup"),
                    outcome("setup"),
                    phase(2, "t::a", "call"),
                    unknown(2),
                    exit.clone(),
                ],
                "py:unknown",
            ),
            (
                "no outcome",
                vec![
                    process.clone(),
                    phase(1, "t::a", "call"),
                    outcome("call"),
                    phase(2, "t::b", "call"),
                    unknown(2),
                    exit.clone(),
                ],
                "py:unknown",
            ),
            (
                "background",
                vec![
                    process.clone(),
                    unknown(0),
                    phase(1, "t::a", "call"),
                    outcome("call"),
                    exit.clone(),
                ],
                "py:unknown",
            ),
        ] {
            let directory = temporary("unknown-context");
            write_transport(&directory.join("main.1.mmap"), &records, 0);
            let built = build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
            );
            let got = built
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(got.contains(said), "{label}: {got}");
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// A slot gone between the listing and the look at it is read as gone;
    /// one left with no layout to read it by is refused.
    #[test]
    fn a_slot_gone_while_read_is_skipped_and_one_without_a_layout_refused() {
        let directory = killed_process("py-slot-race", &slot_bytes(1, Some(SLOT_DIGEST), &[16]));
        // Listed: layout.json, the slot, the transport.
        let read = crate::fault::during(
            "fs.symlink_metadata:2#python-evidence.read-evidence-directory-with.entry-metadata@2",
            || read_evidence_directory(&directory, "run-1"),
        );
        assert!(read.is_ok(), "{:?}", read.err());
        // Gone by the time it is opened: harvested by a process that closed.
        let opened = crate::fault::during(
            "fs.open:2#python-evidence.read-evidence-directory-with.map-slot",
            || read_evidence_directory(&directory, "run-1"),
        );
        assert!(opened.is_ok(), "{:?}", opened.err());
        // Opened but no longer readable is refused.
        assert!(
            crate::fault::during(
                "fs.open:13#python-evidence.read-evidence-directory-with.map-slot",
                || { read_evidence_directory(&directory, "run-1") }
            )
            .is_err()
        );
        fs::remove_file(directory.join("layout.json")).unwrap();
        assert!(matches!(
            read_evidence_directory(&directory, "run-1"),
            Err(PythonEvidenceError::InvalidTransport { reason, .. })
                if reason.contains("without the run's slot layout")
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_slot_needs_its_transport_and_a_partial_layout_is_ignored() {
        let directory = killed_process("py-slot-orphan", &slot_bytes(1, Some(SLOT_DIGEST), &[16]));
        // A layout write cut short by the process dying is left behind.
        fs::write(directory.join("layout.json.42.token.partial"), b"{").unwrap();
        assert!(read_evidence_directory(&directory, "run-1").is_ok());
        fs::write(
            directory.join("other.9.token.0.slot"),
            slot_bytes(1, Some(SLOT_DIGEST), &[16]),
        )
        .unwrap();
        assert!(matches!(
            read_evidence_directory(&directory, "run-1"),
            Err(PythonEvidenceError::InvalidTransport { .. })
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_test_s_assertions_are_its_one_assertion_phase() {
        // The per-test assertion phase carries the evidence from the first
        // assertion on; there is no separate phase per assertion line.
        let run = run_with_sites("py-assertion-phase", &[], None, &under("project", ""));
        assert_eq!(
            assertion_sources(&run),
            vec!["tests/test_m.py::test_a".to_string()]
        );
    }

    #[test]
    fn the_runner_names_the_test_file_in_either_path_form() {
        // pytest reports the file from the report's location and unittest from
        // the test's module; either may be absolute or relative. Both name the
        // same project file, and a runner that names none falls back to the
        // node id.
        let root = under("project", "");
        for reported in [
            under("project", "tests/test_m.py"),
            "tests/test_m.py".to_owned(),
            "./tests/test_m.py".to_owned(),
        ] {
            let run = run_with_sites("py-asite-file", &[], Some(reported.as_str()), &root);
            assert_eq!(
                run.request.raw_results[0].test_file.as_deref(),
                Some("tests/test_m.py"),
                "{reported} should resolve to the project path"
            );
        }
        let without = run_with_sites("py-asite-nofile", &[], None, &root);
        assert_eq!(
            without.request.raw_results[0].test_file.as_deref(),
            Some("tests/test_m.py"),
            "a pytest node id already begins with the file"
        );
    }

    /// A run with every kind of phase evidence: setup, a call phase split by
    /// its first assertion, teardown, background, and decision vectors on
    /// both sides of the assertion.
    fn phased_run(name: &str) -> PythonFrontendRun {
        let source = "def f(a, b):\n    if a and b:\n        return 1\n    return 2\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let statements = &obligations.plan.statements;
        let decision = &obligations.manifest.decisions[0].id;
        let test = "tests/test_m.py::test_a";
        let lines = [
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"hit","ctx":0,"id":statements[0].id}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":test,"retry":0,"phase":"setup"}),
            json!({"t":"hits","ctx":1,"ids":[statements[0].id, statements[1].id]}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"setup","outcome":"passed","xfail":false}),
            json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":test,"retry":0,"phase":"call"}),
            json!({"t":"hit","ctx":2,"id":statements[1].id}),
            json!({"t":"dec","ctx":2,"id":decision,"v":"22","o":1}),
            json!({"t":"assert","ctx":2}),
            json!({"t":"hit","ctx":2,"id":statements[2].id}),
            json!({"t":"dec","ctx":2,"id":decision,"v":"21","o":0}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"call","outcome":"passed","xfail":false}),
            json!({"t":"phase","ctx":3,"at":7,"worker":"main","test":test,"retry":0,"phase":"teardown"}),
            json!({"t":"hit","ctx":3,"id":statements[2].id}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"teardown","outcome":"passed","xfail":false}),
            json!({"t":"exit","at":9}),
        ];
        let directory = temporary(name);
        write_transport(&directory.join("main.1.mmap"), &lines, 0);
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        fs::remove_dir_all(directory).unwrap();
        run
    }

    /// A mutant's value probe writes each outcome once per site and
    /// context: the phase's snapshot holds them, and a run that listed its
    /// mutants archives them as `mutants.json`.
    #[test]
    fn a_mutant_probe_s_outcomes_are_the_phase_s_and_the_list_is_archived() {
        let source = "def f(a, b):\n    return a < b\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let statements = &obligations.plan.statements;
        let test = "tests/test_m.py::test_a";
        let lines = [
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"phase","ctx":1,"at":6,"worker":"main","test":test,"retry":0,"phase":"call"}),
            json!({"t":"hit","ctx":1,"id":statements[1].id}),
            json!({"t":"cmp","ctx":1,"id":"m.py:2:12","o":"lt"}),
            json!({"t":"cmp","ctx":1,"id":"m.py:2:12","o":"eq"}),
            json!({"t":"cmps","ctx":1,"v":[["m.py:2:12","gt"],["m.py:3:5","same"]]}),
            json!({"t":"cmps","ctx":1,"v":[]}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"call","outcome":"passed","xfail":false}),
            json!({"t":"exit","at":9}),
        ];
        let directory = temporary("mutant-probes");
        write_transport(&directory.join("main.1.mmap"), &lines, 0);
        let mut run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        fs::remove_dir_all(directory).unwrap();
        let comparisons = run
            .request
            .raw_results
            .iter()
            .flat_map(|raw| raw.runtime.iter())
            .flat_map(|snapshot| snapshot.comparisons.iter())
            .collect::<Vec<_>>();
        assert_eq!(comparisons.len(), 2);
        assert_eq!(comparisons[0].id, "m.py:2:12");
        assert_eq!(comparisons[0].outcomes, ["eq", "gt", "lt"]);
        assert_eq!(comparisons[1].outcomes, ["same"]);
        assert!(
            !run.archive_entries()
                .iter()
                .any(|entry| entry.path == "mutants.json")
        );
        run.mutants = Some(crate::mutant_list::MutantsFile::listed(
            "python",
            "mutmut@3.8.1",
            BTreeMap::new(),
        ));
        let entries = run.archive_entries();
        let listed = entries
            .iter()
            .find(|entry| entry.path == "mutants.json")
            .unwrap();
        let read: crate::mutant_list::MutantsFile =
            serde_json::from_slice(&listed.contents).unwrap();
        assert_eq!(read.mutant_set.as_deref(), Some("mutmut@3.8.1"));
        // An outcome of a context no phase declared is refused, alone or
        // with others.
        for record in [
            json!({"t":"cmp","ctx":7,"id":"m.py:2:12","o":"lt"}),
            json!({"t":"cmps","ctx":7,"v":[["m.py:2:12","lt"]]}),
        ] {
            let directory = temporary("mutant-probes-unknown");
            write_transport(
                &directory.join("main.1.mmap"),
                &[lines[0].clone(), record, json!({"t":"exit","at":9})],
                0,
            );
            let unknown = read_evidence_directory(&directory, "run-1").err().unwrap();
            assert!(
                matches!(
                    unknown,
                    PythonEvidenceError::UnknownContext { context: 7, .. }
                ),
                "{unknown:?}"
            );
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// A server that left no interpreter's evidence, or evidence that is no
    /// directory, makes no run.
    #[test]
    fn a_server_without_evidence_makes_no_run() {
        let obligations = build_python_obligations("m.py", "x = 1\n").unwrap();
        let server_run = |directory: &Path| {
            build_python_server_run(
                &obligations.manifest,
                directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                &[],
            )
            .err()
            .map(|error| format!("{error:?}"))
        };
        let directory = temporary("server-without-evidence");
        let empty = server_run(&directory).unwrap();
        assert!(!empty.starts_with("Io"), "{empty}");
        fs::remove_dir_all(&directory).unwrap();
        fs::write(&directory, b"x").unwrap();
        let unlisted = server_run(&directory).unwrap();
        assert!(unlisted.starts_with("Io"), "{unlisted}");
        fs::remove_file(directory).unwrap();
    }

    #[test]
    fn a_snapshot_that_names_its_phase_analyses_as_the_events_it_replaces() {
        // Python names a snapshot's phase once instead of writing an explicit
        // event per hit and vector. Every count and relation the analysis
        // derives must be the one those events gave.
        use crate::coverage_report::{RuntimeEvent, analyze_coverage_results};
        let run = phased_run("py-phase-named");
        let named = &run.request;
        assert!(
            named
                .raw_results
                .iter()
                .flat_map(|raw| &raw.runtime)
                .filter(|snapshot| snapshot.phase_id.is_some())
                .count()
                >= 4,
            "setup, call, assertion and teardown each name their phase"
        );
        let mut events = named.clone();
        for snapshot in events
            .raw_results
            .iter_mut()
            .flat_map(|raw| raw.runtime.iter_mut())
        {
            let Some(phase) = snapshot.phase_id.take() else {
                continue;
            };
            let mut clock = 1;
            let mut event = |event_type: &str, id: &str, vector: Option<McdcVector>| {
                clock += 1;
                RuntimeEvent {
                    event_type: event_type.into(),
                    id: id.into(),
                    vector,
                    timestamp_ms: clock,
                    phase_id: Some(phase.clone()),
                    environment: "python".into(),
                }
            };
            let mut written = snapshot
                .hits
                .iter()
                .map(|hit| event("hit", hit, None))
                .collect::<Vec<_>>();
            for decision in &snapshot.decisions {
                for vector in &decision.vectors {
                    written.push(event("decision", &decision.id, Some(vector.clone())));
                }
            }
            snapshot.events = written;
        }
        let from_names = analyze_coverage_results(named).unwrap();
        let from_events = analyze_coverage_results(&events).unwrap();
        assert!(
            from_names
                .view
                .phases
                .iter()
                .any(|phase| phase.explicit_events > 1),
            "the fixture's phases carry explicit evidence"
        );
        assert_eq!(
            serde_json::to_value(&from_names).unwrap(),
            serde_json::to_value(&from_events).unwrap()
        );
    }

    #[test]
    fn analysing_the_archived_request_is_analysing_the_archive() {
        // Publication analyses the request it has just archived instead of
        // reading the archive back. The two must agree to the byte.
        use crate::coverage_report::{
            ArchiveReportRequest, ExitCodeInput, TransportStats, analyze_coverage_archive,
            analyze_frontend_request,
        };
        let run = phased_run("py-archived");
        let directory = temporary("py-archived-archive");
        let archive = directory.join("evidence.raw.gz");
        crate::evidence_archive::write_archive(run.archive_entries(), &archive).unwrap();
        let integrity = json!({"schemaVersion": 2});
        let from_archive = analyze_coverage_archive(&ArchiveReportRequest {
            archive_path: archive,
            run_id: "run-1".into(),
            generated_at: "then".into(),
            integrity: Some(integrity.clone()),
            test_exit_code: ExitCodeInput::Present(Some(0)),
            test_filter: None,
        })
        .unwrap();
        let in_memory = analyze_frontend_request(
            &run.declaration,
            &CoverageReportRequest {
                run_id: "run-1".into(),
                generated_at: "then".into(),
                integrity: Some(integrity),
                test_exit_code: ExitCodeInput::Present(Some(0)),
                ..run.request.clone()
            },
            TransportStats::none(),
        )
        .unwrap();
        // A request whose results are another run's is refused.
        assert!(
            analyze_frontend_request(
                &run.declaration,
                &CoverageReportRequest {
                    run_id: "another-run".into(),
                    ..run.request.clone()
                },
                TransportStats::none(),
            )
            .is_err()
        );
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(
            serde_json::to_value(&in_memory).unwrap(),
            serde_json::to_value(&from_archive).unwrap()
        );
    }

    #[test]
    fn evidence_before_the_first_assertion_links_to_it_when_the_test_passes() {
        // The runtime's marker says everything the call phase recorded so far
        // ran before an assertion. That evidence carries an assertion phase
        // that passed with the test; what ran after the marker, and all of a
        // test that failed, stays execution only. A second marker is inert.
        // Hits come one to a record or several, before it as after it.
        let source = "def f(a):\n    return a\n\n\ndef g(b):\n    return b\n\n\ndef h(c, d):\n    if c and d:\n        return c\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let before = &obligations.plan.statements[0].id;
        let after = &obligations.plan.statements[1].id;
        let decision = &obligations.manifest.decisions[0].id;
        let run_with = |name: &str, outcome: &str| {
            let lines = [
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":before}),
                json!({"t":"hits","ctx":1,"ids":[before]}),
                json!({"t":"assert","ctx":1}),
                json!({"t":"assert","ctx":1}),
                json!({"t":"hit","ctx":1,"id":after}),
                json!({"t":"decs","ctx":1,"v":[[decision, "21", 0]]}),
                json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":outcome,"xfail":false}),
                json!({"t":"exit","at":9}),
            ];
            let directory = temporary(name);
            write_transport(&directory.join("main.1.mmap"), &lines, 0);
            let run = build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
            )
            .unwrap();
            validate_frontend_report_request(&run.declaration, &run.request).unwrap();
            fs::remove_dir_all(directory).unwrap();
            run
        };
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
        assert_eq!(passed.test, "tests/test_m.py::test_a");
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
        assert!(
            passed
                .runtime
                .iter()
                .filter(|snapshot| snapshot.phase_id.as_ref() == Some(&assertion.id))
                .all(|snapshot| snapshot.decisions.is_empty()),
            "the decision was made after the marker"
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
    fn repeated_runtime_limitations_keep_each_affected_file_once() {
        let mut manifest = build_python_obligations("a.py", "x = 1\n")
            .unwrap()
            .manifest;
        let second = build_python_obligations("b.py", "y = 2\n")
            .unwrap()
            .manifest;
        manifest.points.extend(second.points);
        let directory = temporary("repeated-limitations");
        let mut records = vec![
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":[]}),
            json!({"t":"outcome","worker":"main","test":"test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
        ];
        for _ in 0..1000 {
            for file in ["a.py", "b.py"] {
                records.push(json!({"t":"limitation","id":"python-probes-unobserved-module","file":file,"reason":"entry script"}));
            }
        }
        write_transport(&directory.join("main.1.mmap"), &records, 0);
        let evidence = read_evidence_directory(&directory, "run-1").unwrap();
        assert_eq!(
            evidence.limitations.len(),
            2,
            "deduplicate before manifest expansion"
        );
        let run = build_python_frontend_run(
            &manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let limitations = &run.request.manifest.limitations;
        assert_eq!(limitations.len(), 2);
        assert_ne!(limitations[0]["id"], limitations[1]["id"]);
        assert_eq!(limitations[0]["file"], "a.py");
        assert_eq!(limitations[1]["file"], "b.py");
        assert_eq!(limitations[0]["code"], "python-probes-unobserved-module");
        assert_eq!(run.request.manifest.unmeasured.len(), 2);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_script_run_unobserved_stays_measured_where_its_imports_were_observed() {
        // issue #40: tests import `bin/anti-drift-gate.py` and also run it as
        // `python bin/anti-drift-gate.py`. The direct run made the whole file
        // unmeasured, discarding what the imports were seen to run.
        let imported = build_python_obligations("imported.py", "def f():\n    return 1\n").unwrap();
        let only_run = build_python_obligations("only_run.py", "y = 2\n").unwrap();
        let mut manifest = imported.manifest.clone();
        manifest.points.extend(only_run.manifest.points.clone());
        let statement = &imported.plan.statements[0];
        let directory = temporary("script-and-import");
        let records = vec![
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":["pytest"]}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
            json!({"t":"hit","ctx":1,"id":statement.id}),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            json!({"t":"limitation","id":"python-probes-unobserved-module","file":"imported.py","reason":"entry script"}),
            json!({"t":"limitation","id":"python-probes-unobserved-module","file":"only_run.py","reason":"entry script"}),
        ];
        write_transport(&directory.join("main.1.mmap"), &records, 0);
        let run = build_python_frontend_run(
            &manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        let unmeasured = &run.request.manifest.unmeasured;
        let file_points = |file: &str| {
            manifest
                .points
                .iter()
                .filter(|point| point.file == file)
                .map(|point| point.id.clone())
                .collect::<Vec<_>>()
        };
        assert!(
            file_points("imported.py")
                .iter()
                .all(|id| !unmeasured.contains(id)),
            "an observed file keeps its measurement"
        );
        assert!(
            file_points("only_run.py")
                .iter()
                .all(|id| unmeasured.contains(id)),
            "a file nothing observed stays unmeasured"
        );
        // Both still say so: the imported file's numbers are a lower bound.
        let files = run
            .request
            .manifest
            .limitations
            .iter()
            .map(|limitation| limitation["file"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>();
        assert!(files.contains("imported.py") && files.contains("only_run.py"));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A file-wide limitation other than an unobserved module takes the
    /// whole file out of the denominator even where it was seen to run; one
    /// that names no file or obligation stands on the first measured file;
    /// one for a file outside the run takes nothing out; and one naming an
    /// obligation the run does not have is refused.
    #[test]
    fn runtime_limitations_take_out_what_they_name() {
        let measured = build_python_obligations("m.py", "def f():\n    return 1\n").unwrap();
        let statement = &measured.plan.statements[0];
        let run_with = |label: &str, limitations: &[serde_json::Value]| {
            let directory = temporary(label);
            let mut records = vec![
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":statement.id}),
                json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            ];
            records.extend(limitations.iter().cloned());
            write_transport(&directory.join("main.1.mmap"), &records, 0);
            let run = build_python_frontend_run(
                &measured.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
            );
            fs::remove_dir_all(directory).unwrap();
            run
        };
        let run = run_with(
            "limitations",
            &[
                json!({"t":"limitation","id":"python-code-object-unmapped","file":"m.py","reason":"no ranges"}),
                json!({"t":"limitation","id":"python-monitoring-unavailable","reason":"off"}),
                json!({"t":"limitation","id":"python-code-object-unmapped","file":"elsewhere.py","reason":"no ranges"}),
            ],
        )
        .unwrap();
        let manifest = &run.request.manifest;
        assert!(
            measured
                .manifest
                .points
                .iter()
                .all(|point| manifest.unmeasured.contains(&point.id)),
            "{:?}",
            manifest.unmeasured
        );
        let bare = manifest
            .limitations
            .iter()
            .find(|limitation| limitation["code"] == "python-monitoring-unavailable")
            .unwrap();
        assert_eq!(bare["id"], "python-monitoring-unavailable");
        assert_eq!(
            (bare["file"].as_str(), bare["line"].as_u64()),
            (Some("m.py"), Some(1))
        );
        assert!(
            manifest
                .limitations
                .iter()
                .any(|limitation| limitation["file"] == "elsewhere.py")
        );
        assert!(matches!(
            run_with(
                "unknown-obligation",
                &[json!({"t":"limitation","id":"python-decision-partially-mapped","reason":"folded","obligation":"nope"})],
            ),
            Err(PythonEvidenceError::UnknownObligation(id)) if id == "nope"
        ));
        // A phase that hit an obligation the run does not have.
        assert!(matches!(
            run_with("unknown-hit", &[json!({"t":"hit","ctx":1,"id":"nowhere"})]),
            Err(PythonEvidenceError::UnknownObligation(id)) if id == "nowhere"
        ));
        // And one hit before the test's first assertion: the call phase
        // holds it too, and is refused for it first.
        let directory = temporary("unknown-asserted");
        write_transport(
            &directory.join("main.1.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":"before"}),
                json!({"t":"assert","ctx":1}),
                json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            ],
            0,
        );
        assert!(matches!(
            build_python_frontend_run(&measured.manifest, &directory, "run-1", "now", 0, Path::new(""), Ahead::default()),
            Err(PythonEvidenceError::UnknownObligation(id)) if id == "before"
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn joins_phases_outcomes_hits_and_vectors_into_exact_results() {
        let source = "def f(a, b):\n    if a and b:\n        return 1\n    return 0\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let decision = &obligations.plan.decisions[0];
        let statement = &obligations.plan.statements[0];
        let directory = temporary("join");
        let lines = [
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"hit","ctx":0,"id":statement.id}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call"}),
            json!({"t":"dec","ctx":1,"id":decision.id,"v":"22","o":1}),
            json!({"t":"hit","ctx":1,"id":decision.outcome_true}),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"setup","outcome":"passed","xfail":false}),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_a","retry":0,"phase":"teardown","outcome":"passed","xfail":false}),
            json!({"t":"limitation","id":"python-decision-partially-mapped","reason":"folded","obligation":decision.id}),
            json!({"t":"exit","at":9}),
        ];
        write_transport(&directory.join("main.1.mmap"), &lines, 0);
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        assert_eq!(run.tests, 1);
        assert_eq!(run.request.raw_results.len(), 2);
        let test = &run.request.raw_results[0];
        assert_eq!(test.status.as_deref(), Some("passed"));
        assert_eq!(test.phases.len(), 3);
        assert_eq!(test.runtime.len(), 1);
        assert_eq!(test.runtime[0].decisions.len(), 1);
        assert!(test.runtime[0].phase_id.is_some());
        assert!(test.runtime[0].events.is_empty());
        let background = &run.request.raw_results[1];
        assert_eq!(background.role, "background");
        assert!(run.request.manifest.unmeasured.contains(&decision.id));
        assert!(run.declaration.structural_limitations.contains(&stable_id(
            "python-decision-partially-mapped",
            &["", &decision.id]
        )));
        fs::remove_dir_all(directory).unwrap();
    }

    /// Every record of a run's evidence with each of its fields gone, null
    /// or of another kind, and each record gone: the run is built or
    /// refused, never with a panic.
    #[test]
    fn evidence_with_any_field_damaged_is_read_or_refused() {
        let source = "def f(a, b):\n    if a and b:\n        return 1\n    return 2\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let statements = &obligations.plan.statements;
        let decision = &obligations.manifest.decisions[0].id;
        let test = "tests/test_m.py::test_a";
        let records = vec![
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"hit","ctx":0,"id":statements[0].id}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":test,"retry":0,"phase":"setup"}),
            json!({"t":"hits","ctx":1,"ids":[statements[0].id, statements[1].id]}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"setup","outcome":"passed","xfail":false}),
            json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":test,"retry":0,"phase":"call"}),
            json!({"t":"dec","ctx":2,"id":decision,"v":"22","o":1}),
            json!({"t":"decs","ctx":2,"v":[[decision, "21", 0]]}),
            json!({"t":"assert","ctx":2}),
            json!({"t":"limitation","id":"python-code-object-unmapped","file":"m.py","reason":"no ranges"}),
            json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"call","outcome":"passed","xfail":false}),
            json!({"t":"exit","at":9}),
        ];
        let build = |records: &[serde_json::Value]| {
            let directory = temporary("damaged-fields");
            write_transport(&directory.join("main.1.mmap"), records, 0);
            let built = build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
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
                    serde_json::Value::String(_) => json!(7),
                    _ => json!("x"),
                };
                for damaged in [None, Some(json!(null)), Some(other)] {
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

    #[test]
    fn a_damaged_record_is_refused_with_what_is_wrong() {
        // The runtime writes none of these. Another version of it, another
        // run's leftovers or a damaged write can, and each is refused rather
        // than read as evidence.
        let source = "def f(a, b):\n    if a and b:\n        return 1\n    return 0\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let decision = obligations.plan.decisions[0].id.clone();
        let process = json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]});
        let phase = json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"t::a","retry":0,"phase":"call"});
        let outcome = json!({"t":"outcome","worker":"main","test":"t::a","retry":0,"phase":"call","outcome":"passed","xfail":false});
        let with = |record: &serde_json::Value, key: &str, value: serde_json::Value| {
            let mut changed = record.clone();
            changed[key] = value;
            changed
        };
        let read = |name: &str, records: Vec<serde_json::Value>| {
            let directory = temporary(name);
            write_transport(&directory.join("main.1.mmap"), &records, 0);
            let said = match build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
            ) {
                Ok(_) => "accepted".to_owned(),
                Err(error) => error.to_string(),
            };
            fs::remove_dir_all(directory).unwrap();
            said
        };
        let exit = json!({"t":"exit","at":9});
        assert_eq!(
            read(
                "record-valid",
                vec![
                    process.clone(),
                    phase.clone(),
                    outcome.clone(),
                    exit.clone()
                ]
            ),
            "accepted"
        );
        for (name, records, reason) in [
            (
                "record-version",
                vec![with(&process, "v", json!(2))],
                "unsupported Python evidence version 2",
            ),
            (
                "record-run",
                vec![with(&process, "run", json!("run-0"))],
                "belongs to run run-0, expected run-1",
            ),
            (
                "record-pid",
                vec![with(&process, "pid", json!(7))],
                "does not match the transport owner",
            ),
            (
                "record-python",
                vec![with(&process, "python", json!("3.8.1"))],
                "the test command ran Python 3.8.1",
            ),
            (
                "record-context",
                vec![process.clone(), with(&phase, "ctx", json!(0))],
                "phase context 0 is reserved",
            ),
            (
                "record-phase",
                vec![process.clone(), with(&phase, "phase", json!("body"))],
                "unknown pytest phase",
            ),
            (
                "record-identity",
                vec![process.clone(), with(&phase, "test", json!(" "))],
                "must name a worker and test",
            ),
            (
                "record-worker",
                vec![process.clone(), with(&phase, "worker", json!(""))],
                "must name a worker and test",
            ),
            (
                "record-python-short",
                vec![with(&process, "python", json!("3"))],
                "the test command ran Python 3",
            ),
            (
                "record-empty-digits",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"dec","ctx":1,"id":decision,"v":"","o":1}),
                ],
                "decision vector digits must be 0, 1 or 2",
            ),
            (
                "record-batch-bad-digit",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"decs","ctx":1,"v":[[decision, "29", 1]]}),
                ],
                "decision vector digits must be 0, 1 or 2",
            ),
            (
                "record-outcome-phase",
                vec![process.clone(), with(&outcome, "phase", json!("body"))],
                "unknown test outcome phase",
            ),
            (
                "record-outcome",
                vec![process.clone(), with(&outcome, "outcome", json!("maybe"))],
                "unknown test outcome",
            ),
            (
                "record-runner",
                vec![process.clone(), with(&outcome, "runner", json!("nose"))],
                "unknown Python test runner",
            ),
            (
                "record-two-runners",
                vec![
                    process.clone(),
                    outcome.clone(),
                    with(&outcome, "runner", json!("unittest")),
                ],
                "one attempt was reported by two runners",
            ),
            (
                "record-digits",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"dec","ctx":1,"id":decision,"v":"23","o":1}),
                ],
                "decision vector digits must be 0, 1 or 2",
            ),
            (
                "record-decision-outcome",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"dec","ctx":1,"id":decision,"v":"22","o":2}),
                ],
                "decision outcome must be 0 or 1",
            ),
            (
                "record-batch-digits",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"decs","ctx":1,"v":[[decision, "", 1]]}),
                ],
                "decision vector digits must be 0, 1 or 2",
            ),
            (
                "record-batch-outcome",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"decs","ctx":1,"v":[[decision, "21", 3]]}),
                ],
                "decision outcome must be 0 or 1",
            ),
            (
                "record-unknown-hit",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"hit","ctx":1,"id":"py:nowhere"}),
                    outcome.clone(),
                    exit.clone(),
                ],
                "unknown obligation: py:nowhere",
            ),
            (
                "record-unknown-decision",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"dec","ctx":1,"id":"py:nodecision","v":"22","o":1}),
                    outcome.clone(),
                    exit.clone(),
                ],
                "unknown obligation: py:nodecision",
            ),
            (
                "record-short-vector",
                vec![
                    process.clone(),
                    phase.clone(),
                    json!({"t":"dec","ctx":1,"id":decision,"v":"2","o":1}),
                    outcome.clone(),
                    exit.clone(),
                ],
                "reported 1 condition values, expected 2",
            ),
        ] {
            let said = read(name, records);
            assert!(said.contains(reason), "{name}: {said}");
        }
    }

    // The transport is version 2, checksummed with CRC-32; a payload that
    // does not match its checksum, and any other version, are refused rather
    // than guessed at.
    #[test]
    fn a_transport_is_read_only_at_its_version_and_checksum() {
        let obligations = build_python_obligations("m.py", "x = 1\n").unwrap();
        let process = json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"p","argv":[]});
        let read = |name: &str, version: u32, corrupt: Option<usize>| {
            let directory = temporary(name);
            write_transport_version(
                &directory.join("main.1.mmap"),
                std::slice::from_ref(&process),
                0,
                version,
                corrupt,
            );
            let outcome = build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default(),
            );
            fs::remove_dir_all(directory).unwrap();
            outcome.map(|_| ()).map_err(|error| error.to_string())
        };
        let current = read("checksum-v2", TRANSPORT_VERSION, None);
        // Version 1, which an older runtime wrote with FNV-1a, is no longer read.
        let older = read("checksum-v1", 1, None).unwrap_err();
        assert!(older.contains("version"), "{older}");
        assert!(
            !current
                .as_ref()
                .err()
                .is_some_and(|error| error.contains("checksum")),
            "{current:?}"
        );
        let corrupted = read("checksum-bad", TRANSPORT_VERSION, Some(0)).unwrap_err();
        assert!(corrupted.contains("checksum does not match"), "{corrupted}");
        let unknown = read("checksum-v3", TRANSPORT_VERSION + 1, None).unwrap_err();
        assert!(unknown.contains("version"), "{unknown}");
    }

    #[test]
    fn mixed_pytest_and_unittest_runs_have_distinct_runner_limitations() {
        let obligations = build_python_obligations("m.py", "def f():\n    return 1\n").unwrap();
        let directory = temporary("mixed-runners");
        let mut records = vec![json!({"t":"process","v":1,"run":"run-1","pid":1,
            "worker":"main","python":"3.11.11","executable":"python","argv":["pytest"]})];
        for (index, runner) in [PYTEST_RUNNER, UNITTEST_RUNNER].iter().enumerate() {
            let test = format!("tests/test_m.py::test_{runner}");
            records.push(
                json!({"t":"phase","ctx":index+1,"at":index+5,"worker":"main",
                "test":test,"retry":0,"phase":"call"}),
            );
            records.push(json!({"t":"hit","ctx":index+1,"id":obligations.plan.statements[0].id}));
            records.push(json!({"t":"outcome","worker":"main","test":test,"retry":0,
                "phase":"call","outcome":"passed","xfail":false,"runner":runner}));
        }
        write_transport(&directory.join("main.1.mmap"), &records, 0);
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        assert_eq!(run.tests, 2);
        assert_eq!(run.declaration.runners.len(), 2);
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        for runner in &run.declaration.runners {
            assert_eq!(runner.limitations.len(), 1);
            assert_eq!(runner.attribution.action, AttributionPrecision::Unavailable);
            assert_eq!(
                runner.limitations[0].scopes,
                [FrontendLimitationScope::Action]
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_phase_its_runner_reported_more_than_once_is_one_phase() {
        // pytest-subtests reports every subtest under the same node id and the
        // same `call` phase, so an attempt carries several outcomes for the
        // identity a phase id is derived from. Each became its own phase with
        // the same id, and the run was refused whole -- a suite of 6872 tests
        // lost two and three-quarter hours of measurement to it (#40). The
        // outcomes fold the way an attempt's do: a failure anywhere is the
        // phase's.
        let source = "def f(a):\n    return a\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let directory = temporary("subtests");
        let subtest = |outcome: &str| {
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_many","retry":0,
                   "phase":"call","outcome":outcome,"xfail":false})
        };
        let lines = [
            json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
            json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":"tests/test_m.py::test_many","retry":0,"phase":"call"}),
            json!({"t":"hit","ctx":1,"id":obligations.plan.statements[0].id}),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_many","retry":0,"phase":"setup","outcome":"passed","xfail":false}),
            subtest("passed"),
            subtest("passed"),
            subtest("failed"),
            subtest("passed"),
            json!({"t":"outcome","worker":"main","test":"tests/test_m.py::test_many","retry":0,"phase":"teardown","outcome":"passed","xfail":false}),
            json!({"t":"exit","at":9}),
        ];
        write_transport(&directory.join("main.1.mmap"), &lines, 0);
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            1,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        // The protocol refuses a repeated phase id, which is what threw the
        // run away; nothing may reach it twice.
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let test = &run.request.raw_results[0];
        assert_eq!(
            test.phases.len(),
            3,
            "setup, one call, teardown: {:?}",
            test.phases
        );
        assert_eq!(
            test.phases
                .iter()
                .filter(|phase| phase.kind == "test")
                .count(),
            1,
            "the subtests share the call phase their coverage was recorded under"
        );
        assert_eq!(
            test.status.as_deref(),
            Some("failed"),
            "a subtest that failed fails its test"
        );
        // And the coverage recorded under that identity survives the fold.
        assert_eq!(test.runtime.len(), 1);
        assert!(!test.runtime[0].hits.is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn fails_closed_without_an_interpreter_or_tests() {
        let obligations = build_python_obligations("m.py", "x = 1\n").unwrap();
        let directory = temporary("empty");
        assert!(matches!(
            build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default()
            ),
            Err(PythonEvidenceError::NoInterpreter)
        ));
        let path = directory.join("main.1.mmap");
        write_transport(
            &path,
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"p","argv":[]}),
            ],
            0,
        );
        assert!(matches!(
            build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default()
            ),
            Err(PythonEvidenceError::NoTests)
        ));
        // A killed writer may have copied part of its next payload without
        // publishing the commit byte. The reader must stop at that frame,
        // even when the tail would be invalid JSON if treated as committed.
        let mut torn = fs::read(&path).unwrap();
        let process_length = transport_u32(&torn, TRANSPORT_HEADER_SIZE + 4).unwrap() as usize;
        let torn_cursor =
            align_transport(TRANSPORT_HEADER_SIZE + TRANSPORT_RECORD_HEADER_SIZE + process_length)
                .unwrap();
        torn[torn_cursor + 4..torn_cursor + 8].copy_from_slice(&5_u32.to_le_bytes());
        torn[torn_cursor + TRANSPORT_RECORD_HEADER_SIZE
            ..torn_cursor + TRANSPORT_RECORD_HEADER_SIZE + 5]
            .copy_from_slice(b"{nope");
        fs::write(&path, torn).unwrap();
        assert!(matches!(
            build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default()
            ),
            Err(PythonEvidenceError::NoTests)
        ));
        write_transport(
            &path,
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.8.20","executable":"p","argv":[]}),
            ],
            0,
        );
        assert!(matches!(
            build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default()
            ),
            Err(PythonEvidenceError::UnsupportedPython(_))
        ));
        write_transport(
            &path,
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"p","argv":[]}),
            ],
            2,
        );
        assert!(matches!(
            build_python_frontend_run(
                &obligations.manifest,
                &directory,
                "run-1",
                "now",
                0,
                Path::new(""),
                Ahead::default()
            ),
            Err(PythonEvidenceError::DroppedRecords { count: 2, .. })
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A runtime path is the project file it names, or nothing outside it.
    /// An evidence directory holds only what a run writes: a missing one is
    /// empty, a cut-short layout and an unsized slot are passed over, and
    /// anything else -- a directory, an unknown name, a bad shared-memory
    /// marker -- is refused by name.
    #[test]
    fn evidence_entries_and_paths_are_read_or_refused_by_name() {
        use crate::test_directory::native;
        let project = native("/project");
        let root = Path::new(&project);
        assert_eq!(
            relative(root, &native("/project/src/a.py")).as_deref(),
            Some("src/a.py")
        );
        assert_eq!(relative(root, "./src/a.py").as_deref(), Some("src/a.py"));
        assert_eq!(relative(root, &native("/elsewhere/a.py")), None);
        assert_eq!(relative(root, "../a.py"), None);
        assert_eq!(relative(root, &project), None);
        let base = std::env::temp_dir().join(format!(
            "supercov-python-entries-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&base).unwrap();
        let base = crate::test_directory::TestDirectory::adopt(base);
        let read = |directory: &Path| match read_evidence_directory(directory, "run") {
            Ok(evidence) => format!("ok {}", evidence.interpreters),
            Err(error) => format!("{error:?}"),
        };
        assert_eq!(read(&base.join("missing")), "ok 0");
        let fresh = |label: &str| {
            let directory = base.join(label);
            fs::create_dir(&directory).unwrap();
            directory
        };
        let passed_over = fresh("passed-over");
        fs::write(
            passed_over.join(format!("{SLOT_LAYOUT_NAME}.1.partial")),
            b"cut",
        )
        .unwrap();
        fs::write(passed_over.join("p.1.slot"), b"").unwrap();
        assert!(
            read(&passed_over).starts_with("ok"),
            "{}",
            read(&passed_over)
        );
        let nested = fresh("nested");
        fs::create_dir(nested.join("inner.mmap")).unwrap();
        assert!(read(&nested).contains("UnsafeEntry"), "{}", read(&nested));
        let unknown = fresh("unknown");
        fs::write(unknown.join("notes.txt"), b"x").unwrap();
        assert!(read(&unknown).contains("notes.txt"), "{}", read(&unknown));
        for (label, marker) in [
            ("no-size", "/name".to_owned()),
            ("bad-size", "/name big".to_owned()),
            ("long-name", format!("/{} 64", "a".repeat(40))),
            ("no-slash", "name 64".to_owned()),
            ("bad-char", "/na-me 64".to_owned()),
        ] {
            let directory = fresh(label);
            fs::write(directory.join("p.1.shm"), marker.as_bytes()).unwrap();
            assert!(
                read(&directory).contains("UnsafeEntry"),
                "{label}: {}",
                read(&directory)
            );
        }
        // Killed before it named its object: nothing to read.
        let unnamed = fresh("unnamed");
        fs::write(unnamed.join("p.1.shm"), b"").unwrap();
        assert!(read(&unnamed).starts_with("ok"), "{}", read(&unnamed));
        // A well-named object nothing holds any more, and one an earlier
        // read already copied into the slot file beside its marker.
        for (label, copied) in [("named", false), ("copied", true)] {
            let directory = fresh(label);
            fs::write(directory.join("p.1.shm"), b"/p.1.token 64").unwrap();
            if copied {
                fs::write(directory.join("p.1.slot"), b"").unwrap();
            }
            assert!(
                read(&directory).starts_with("ok"),
                "{label}: {}",
                read(&directory)
            );
        }
        // Evidence that is not a directory cannot be listed.
        let file = base.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(read(&file).starts_with("Io"), "{}", read(&file));
        // Below a file nothing can be found, which is no race to forgive.
        // Windows answers such a path as not found: there it reads as a slot
        // its process already removed.
        let below = file.join("p.1.slot");
        let metadata = entry_metadata("p.1.slot", &below);
        let mapped = map_slot(&below);
        if cfg!(unix) {
            assert!(metadata.is_err());
            assert!(mapped.is_err());
        } else {
            assert!(matches!(metadata, Ok(None)), "{metadata:?}");
            assert!(matches!(mapped, Ok(None)));
        }
        // A directory where a slot or the evidence should be opens, and is
        // nothing to map.
        #[cfg(unix)]
        {
            assert!(map_slot(&base).is_err());
            assert!(map_evidence(&base).is_err());
        }
        let no_marker = |marker: &Path| {
            materialize_shared_slot(marker, "p.1.slot", &|_| unreachable!()).map_err(|_| ())
        };
        assert_eq!(no_marker(&base.join("missing/p.1.shm")), Ok(None));
        // A marker below a file: not found, on Windows, as above.
        let below_marker = no_marker(&file.join("p.1.shm"));
        assert_eq!(below_marker, if cfg!(unix) { Err(()) } else { Ok(None) });
    }

    /// What a macOS process kept in shared memory is copied into a slot file
    /// beside its marker, cut to the size the process gave it, and read with
    /// the rest; an object smaller than that size was not the process's.
    #[test]
    fn a_shared_slot_is_copied_beside_its_marker_and_read_with_the_rest() {
        let directory = temporary("py-shared-slot");
        fs::write(directory.join("p.1.shm"), b"/p.1.token 3").unwrap();
        let shared = |name: &[u8]| {
            assert_eq!(name, b"/p.1.token");
            Ok(Some(b"abcdef".to_vec()))
        };
        // Copied, then joined to its process's transport, which is missing.
        let error = read_evidence_directory_with(&directory, "run-1", &shared, Ahead::default())
            .unwrap_err();
        assert!(
            matches!(&error, PythonEvidenceError::InvalidTransport { file, .. } if file == "p.1.slot"),
            "{error:?}"
        );
        assert_eq!(fs::read(directory.join("p.1.slot")).unwrap(), b"abc");
        fs::remove_file(directory.join("p.1.slot")).unwrap();
        let short = |_: &[u8]| Ok(Some(b"ab".to_vec()));
        assert!(matches!(
            materialize_shared_slot(&directory.join("p.1.shm"), "p.1.slot", &short),
            Err(PythonEvidenceError::InvalidTransport { .. })
        ));
        assert!(!directory.join("p.1.slot").exists());
        // Shared memory that cannot be read, and a copy that cannot be
        // written, are errors of their own.
        let unreadable = |_: &[u8]| Err(PythonEvidenceError::Io("no shared memory".into()));
        assert!(matches!(
            materialize_shared_slot(&directory.join("p.1.shm"), "p.1.slot", &unreadable),
            Err(PythonEvidenceError::Io(reason)) if reason == "no shared memory"
        ));
        let unwritten = crate::fault::during("fs.write", || {
            materialize_shared_slot(&directory.join("p.1.shm"), "p.1.slot", &shared)
        });
        assert!(matches!(unwritten, Err(PythonEvidenceError::Io(_))));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A slot layout that is no JSON is refused as such.
    #[test]
    fn a_slot_layout_that_is_no_json_is_refused() {
        let directory = killed_process(
            "py-layout-garbage",
            &slot_bytes(1, Some(SLOT_DIGEST), &[16]),
        );
        fs::write(directory.join("layout.json"), b"not json").unwrap();
        assert!(matches!(
            read_evidence_directory(&directory, "run-1"),
            Err(PythonEvidenceError::InvalidTransport { file, .. }) if file == "layout.json"
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn decision_vectors_read_each_digit_and_refuse_anything_else() {
        assert_eq!(
            decision_vector("012", 1),
            Ok((vec![None, Some(false), Some(true)], true))
        );
        assert_eq!(decision_vector("2", 0), Ok((vec![Some(true)], false)));
        for (v, o, reason) in [
            ("", 0, "decision vector digits must be 0, 1 or 2"),
            ("13", 0, "decision vector digits must be 0, 1 or 2"),
            ("1", 2, "decision outcome must be 0 or 1"),
        ] {
            assert_eq!(decision_vector(v, o), Err(reason), "{v} {o}");
        }
    }

    #[test]
    fn work_spread_over_threads_comes_back_in_order() {
        let items = (0..1000).collect::<Vec<u32>>();
        assert_eq!(
            crate::threads::parallel_map(&items, |item| item * 2),
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_records_make_no_background_and_a_phase_left_unreported_fails() {
        let source = "def f(a):\n    return a\n";
        let obligations = build_python_obligations("m.py", source).unwrap();
        let statement = &obligations.plan.statements[0].id;
        let test = "tests/test_m.py::test_a";
        let directory = temporary("py-unreported-phase");
        write_transport(
            &directory.join("main.1.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.14.4","executable":"python","argv":["pytest"]}),
                json!({"t":"hits","ctx":0,"ids":[]}),
                json!({"t":"decs","ctx":0,"v":[]}),
                json!({"t":"phase","ctx":1,"at":5,"worker":"main","test":test,"retry":0,"phase":"setup"}),
                json!({"t":"outcome","worker":"main","test":test,"retry":0,"phase":"setup","outcome":"passed","xfail":false}),
                // The worker died inside the call.
                json!({"t":"phase","ctx":2,"at":6,"worker":"main","test":test,"retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":2,"id":statement}),
                // One limitation, the second time under the id the first
                // was given.
                json!({"t":"limitation","id":"python-x","reason":"r","file":""}),
                json!({"t":"limitation","id":stable_id("python-x", &["", ""]),"reason":"r"}),
            ],
            0,
        );
        let run = build_python_frontend_run(
            &obligations.manifest,
            &directory,
            "run-1",
            "now",
            1,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        fs::remove_dir_all(directory).unwrap();
        let roles = run
            .request
            .raw_results
            .iter()
            .map(|raw| raw.role.as_str())
            .collect::<Vec<_>>();
        assert_eq!(roles, ["test"]);
        let result = &run.request.raw_results[0];
        assert_eq!(result.status.as_deref(), Some("failed"));
        let call = result
            .phases
            .iter()
            .find(|phase| phase.kind == "test")
            .unwrap();
        assert_eq!(
            call.error.as_deref(),
            Some("the phase started but the runner reported no outcome")
        );
        assert_eq!(
            run.request
                .manifest
                .limitations
                .iter()
                .filter(|limitation| limitation["reason"] == "r")
                .count(),
            1
        );
    }

    #[test]
    fn each_python_evidence_error_says_what_failed() {
        use super::PythonEvidenceError as E;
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
            E::UnsupportedPython("3.8.1".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "could not read Python evidence: gone",
                "unsafe Python evidence entry: ../e",
                "invalid Python evidence record e:2: json",
                "invalid Python evidence transport e: size",
                "Python evidence transport e exhausted its bounded capacity and dropped 3 record(s)",
                "Python evidence belongs to run b, expected a",
                "unsupported Python evidence version 9",
                "Python evidence e:2 references undeclared context 7",
                "Python runtime reported an unknown obligation: o",
                "Python decision d reported 3 condition values, expected 2",
                "no Supercov-hooked Python interpreter ran: the test command did not start CPython 3.9+ with Supercov's start-up hook (PYTHONPATH may be ignored by -I/-E/-S, or the runner is not Python)",
                "the Python run produced no test outcomes; Supercov measures Python through pytest and unittest",
                "Supercov measures CPython 3.9 or newer; the test command ran Python 3.8.1",
            ]
        );
    }

    /// A test over code with nothing to measure is a test of no obligation.
    #[test]
    fn a_test_over_nothing_to_measure_covers_nothing() {
        use serde_json::json;
        let directory = temporary("nothing-to-measure");
        let manifest: CoverageManifest =
            serde_json::from_str(r#"{"decisions":[],"points":[],"branches":[]}"#).unwrap();
        write_transport(
            &directory.join("main.1.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":[]}),
                json!({"t":"outcome","worker":"main","test":"test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
            ],
            0,
        );
        let run = build_python_frontend_run(
            &manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        assert_eq!(run.tests, 1);
        fs::remove_dir_all(directory).unwrap();
    }

    /// A phase the runtime entered and the runner never reported failed,
    /// whichever phase it was: a teardown of a test that passed, or the
    /// setup of a test the runner never reported at all.
    #[test]
    fn a_phase_entered_but_never_reported_is_a_failed_phase_of_its_name() {
        use serde_json::json;
        let built = build_python_obligations("m.py", "x = 1\n").unwrap();
        let statement = &built.plan.statements[0];
        let directory = temporary("unreported-phases");
        write_transport(
            &directory.join("main.1.mmap"),
            &[
                json!({"t":"process","v":1,"run":"run-1","pid":1,"worker":"main","python":"3.11","executable":"python","argv":["pytest"]}),
                json!({"t":"phase","ctx":1,"at":1,"worker":"main","test":"t.py::test_a","retry":0,"phase":"call"}),
                json!({"t":"hit","ctx":1,"id":statement.id}),
                json!({"t":"decs","ctx":1,"v":[]}),
                json!({"t":"outcome","worker":"main","test":"t.py::test_a","retry":0,"phase":"call","outcome":"passed","xfail":false}),
                json!({"t":"phase","ctx":2,"at":2,"worker":"main","test":"t.py::test_a","retry":0,"phase":"teardown"}),
                json!({"t":"hit","ctx":2,"id":statement.id}),
                json!({"t":"phase","ctx":3,"at":3,"worker":"main","test":"t.py::test_b","retry":0,"phase":"setup"}),
                json!({"t":"hit","ctx":3,"id":statement.id}),
            ],
            0,
        );
        let run = build_python_frontend_run(
            &built.manifest,
            &directory,
            "run-1",
            "now",
            0,
            Path::new(""),
            Ahead::default(),
        )
        .unwrap();
        validate_frontend_report_request(&run.declaration, &run.request).unwrap();
        let phase = |test: &str, kind: &str| {
            run.request
                .raw_results
                .iter()
                .find(|raw| raw.test == test)
                .and_then(|raw| raw.phases.iter().find(|phase| phase.kind == kind))
                .map(|phase| (phase.status.clone(), phase.error.is_some()))
        };
        assert_eq!(
            phase("t.py::test_a", "teardown"),
            Some((Some("failed".into()), true))
        );
        assert_eq!(
            phase("t.py::test_b", "setup"),
            Some((Some("failed".into()), true))
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
