//! What a run's sources were: each captured file's bytes and declarations,
//! the per-test execution record written when the run is published, and the
//! change model that says which tests a later edit could have reached.
//! `tests affected`, `runs source` and assertions coverage all read these.

use crate::fault_fs as fs;
use crate::{
    coverage_report::{
        ArchiveReportRequest, CoverageReport, ExitCodeInput, analyze_coverage_archive,
    },
    evidence_archive::{read_archive_each, read_archive_selected},
    run_store::{RunMetadata, StoredRun},
    source_units::{Code, Diff, named},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    path::Path,
};
pub type Files = BTreeMap<String, String>;
pub fn digest(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable map"))
    )
}

/// One-based lines and UTF-8 byte columns, for every language. Text is exact.
pub fn local_path(file: &str) -> bool {
    !file.is_empty()
        && !file.contains(['\\', ':'])
        && file.split('/').all(|p| !matches!(p, "" | "." | ".."))
}
pub fn line_starts(source: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// The text of 1-based `line`, exactly as `str::lines` would yield it: without
/// its line ending, with a carriage return stripped only where a line feed
/// follows it, and with no empty line after a final line feed.
pub fn line_text<'s>(source: &'s str, starts: &[usize], line: usize) -> Option<&'s str> {
    let start = *starts.get(line.checked_sub(1)?)?;
    if start >= source.len() {
        return None;
    }
    match starts.get(line) {
        Some(next) => {
            let text = &source[start..next - 1];
            Some(text.strip_suffix('\r').unwrap_or(text))
        }
        None => Some(&source[start..]),
    }
}

/// Source text held in memory for capture or a verified current-checkout query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Inputs {
    pub language: String,
    pub files: Files,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileFingerprint {
    pub sha256: String,
    pub bytes: usize,
    /// The parser's view of the file: what it declares, each declaration
    /// digested with comments blanked. Absent for a file no parser reads and
    /// in manifests written before this existed; such a file is compared by
    /// its bytes, as every file once was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
}
impl FileFingerprint {
    pub fn of(source: &str) -> Self {
        Self {
            sha256: format!("{:x}", Sha256::digest(source.as_bytes())),
            bytes: source.len(),
            code: None,
        }
    }
    /// Bytes and, where Supercov has a parser for the file, its declarations.
    pub fn read(path: &str, source: &str) -> Self {
        let mut fingerprint = Self::of(source);
        fingerprint.code = crate::source_units::code(path, source);
        fingerprint
    }
    pub fn same_bytes(&self, other: &Self) -> bool {
        self.sha256 == other.sha256
    }
}
pub type FileManifest = BTreeMap<String, FileFingerprint>;

/// The run stores identities and hashes, never complete source files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputManifest {
    pub schema_version: u32,
    pub language: String,
    pub files: FileManifest,
}
/// The Supercov that parsed a kept file. Another may read it differently.
/// Its version stands for its grammars', which its own source does not name.
const ENGINE_BUILD: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("SUPERCOV_ENGINE_SOURCE_SHA256")
);
/// The manifest's schema: files, their bytes and their declarations.
pub const MANIFEST_SCHEMA: u32 = 3;
impl Inputs {
    pub fn manifest(&self) -> InputManifest {
        self.manifest_knowing(&FileManifest::new())
    }

    /// The manifest, with what `known` says of each file whose bytes are
    /// still the ones it read: a file's units depend on its name and text
    /// alone.
    fn manifest_knowing(&self, known: &FileManifest) -> InputManifest {
        // Each file is parsed for its units, one file per core: one after
        // another they were a twentieth of a second of every JavaScript run.
        // A parse apiece is worth a worker; 64 files to one left a project of
        // fewer, cobra's 40, parsing on one thread.
        let files = self.files.iter().collect::<Vec<_>>();
        InputManifest {
            schema_version: MANIFEST_SCHEMA,
            language: self.language.clone(),
            files: crate::threads::parallel_map_up_to(&files, files.len(), |(p, s)| {
                let now = FileFingerprint::of(s);
                let fingerprint = match known.get(*p).filter(|known| known.same_bytes(&now)) {
                    Some(known) => known.clone(),
                    None => FileFingerprint {
                        code: crate::source_units::code(p, s),
                        ..now
                    },
                };
                ((*p).clone(), fingerprint)
            })
            .into_iter()
            .collect(),
        }
    }

    /// [`Inputs::manifest`], parsing only the files that changed since the
    /// last run kept what it read: parsing every file of a Go project again
    /// took a third of Supercov's processor time, from the cores its tests
    /// were compiling on.
    pub fn manifest_kept(&self, root: &Path) -> InputManifest {
        crate::fault::aside(|| self.manifest_kept_in(root))
    }

    fn manifest_kept_in(&self, root: &Path) -> InputManifest {
        let kept = root.join(format!(".supercov/cache/source-units-{}", self.language));
        // fault-site: source-manifest.read-kept
        let known = crate::rust_build_cache::read_checked(root, &kept)
            .and_then(|data| {
                let files = data.strip_prefix(ENGINE_BUILD.as_bytes())?;
                serde_json::from_slice::<FileManifest>(files).ok()
            })
            .unwrap_or_default();
        let manifest = self.manifest_knowing(&known);
        if manifest.files != known {
            let mut data = ENGINE_BUILD.as_bytes().to_vec();
            serde_json::to_writer(&mut data, &manifest.files).expect("plain data serializes");
            // fault-site: source-manifest.write-kept
            crate::rust_build_cache::write_checked(root, &kept, &data);
        }
        manifest
    }

    /// [`Inputs::manifest_kept`], worked out beside the test command: it
    /// depends on the captured text alone, and made after the tests it kept
    /// the command waiting.
    pub fn manifest_beside_tests(self, root: &Path) -> crate::threads::Thread<InputManifest> {
        let root = root.to_owned();
        crate::threads::spawn(move || self.manifest_kept(&root))
    }

    /// [`Inputs::manifest_beside_tests`] for a JavaScript run, which keeps
    /// its sources too ([`Inputs::packed_sources`]).
    pub(crate) fn kept_beside_tests(
        self: &std::sync::Arc<Self>,
        root: &Path,
    ) -> crate::threads::Thread<(InputManifest, Vec<u8>)> {
        let (inputs, root) = (std::sync::Arc::clone(self), root.to_owned());
        crate::threads::spawn(move || (inputs.manifest_kept(&root), inputs.packed_sources()))
    }

    /// The sources as a JavaScript run keeps them (`RUN_SOURCES_FILE`). A
    /// column is placed in its line's text, so the record of what each test
    /// ran is made from them, and by the run's first query the project's own
    /// may have changed.
    pub(crate) fn packed_sources(&self) -> Vec<u8> {
        let files = serde_json::to_vec(&self.files).expect("plain data serializes");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder
            .write_all(&files)
            .and_then(|()| encoder.finish())
            .expect("writing to memory")
    }
}
impl InputManifest {
    pub fn with_sources(&self, files: Files) -> Inputs {
        Inputs {
            language: self.language.clone(),
            files,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestSelector {
    pub file: String,
    pub name: String,
}

/// What each test of a run executed, in the units of that run's manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Executions {
    pub tests: Vec<Execution>,
    /// Per file, the units that hold a probe of their own. A change confined
    /// to these can reach a test only by being run.
    pub probed: BTreeMap<String, Vec<usize>>,
    /// Per file, the units the run actually reached -- every record's, the one
    /// holding execution no test could be credited with included.
    ///
    /// This is the bound on a test whose own reach nothing recorded. It cannot
    /// have run more than the run did, so a change outside this reached no
    /// test at all and a change inside it might have reached any of them.
    /// Without it the only sound answer for such a test would be "affected by
    /// everything", which is true and useless.
    #[serde(default)]
    pub covered: BTreeMap<String, Vec<usize>>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Execution {
    pub test: TestSelector,
    pub passed: bool,
    /// The runner skipped it in every appearance (`#[ignore]`, `test.skip`):
    /// it did not pass, and it did not fail either. A test that skipped
    /// itself as it ran may still have run code, so it stays in the record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
    /// Per file, the innermost unit of every probe this test fired.
    pub files: BTreeMap<String, Vec<usize>>,
    /// How completely `files` describes what this test ran: `exact`, `partial`
    /// where it is a lower bound, or `run-wide` where nothing was recorded.
    ///
    /// Only under `exact` does an absence here mean the test did not run the
    /// code. A Go test that called `t.Parallel()` records nothing of its own,
    /// and a Ruby test records only the lines no earlier test had reached --
    /// so reading either silence as proof is how a change to code a test
    /// exercised comes back as "this test is unaffected".
    #[serde(default = "exact_by_default")]
    pub attribution: String,
    /// How long the test ran under measurement, in milliseconds: every
    /// attempt of every record of it, summed. What a CI splitter balances
    /// parts by. None where its runner said no time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Every execution recorded before attribution was a question was an exact
/// one, so a record that does not say is one.
fn exact_by_default() -> String {
    crate::coverage_report::ATTRIBUTION_EXACT.to_owned()
}
/// How one captured file moved between two runs, judged once and read for
/// every flow.
pub enum FileChange<'a> {
    Same,
    /// Only comments changed: no program can tell.
    CommentsOnly,
    /// Not among the previous run's inputs.
    Added,
    Removed,
    /// No parser reads the file on one side or the other; its bytes moved.
    Bytes,
    Code {
        before: &'a Code,
        after: &'a Code,
        diff: Diff,
        /// The change is confined to declaration bodies that only run: it
        /// reaches a test only if the test ran one of them.
        narrow: bool,
    },
}
pub fn file_change<'a>(
    before: Option<&'a FileFingerprint>,
    after: Option<&'a FileFingerprint>,
    probed: Option<&[usize]>,
) -> Option<FileChange<'a>> {
    let Some(before) = before else {
        return after.map(|_| FileChange::Added);
    };
    let Some(after) = after else {
        return Some(FileChange::Removed);
    };
    if before.same_bytes(after) {
        return Some(FileChange::Same);
    }
    let (Some(old), Some(new)) = (&before.code, &after.code) else {
        return Some(FileChange::Bytes);
    };
    if old.semantic == new.semantic {
        return Some(FileChange::CommentsOnly);
    }
    let diff = old.diff(new);
    let narrow = probed.is_some_and(|probed| diff.narrow(old, probed));
    Some(FileChange::Code {
        before: old,
        after: new,
        diff,
        narrow,
    })
}
/// Every unit that moved, by name: what changed, what arrived, what went.
pub fn describe(before: &Code, after: &Code, diff: &Diff) -> String {
    let mut parts = Vec::new();
    if !diff.changed.is_empty() {
        parts.push(named(diff.changed.iter().map(|i| &before.units[*i])));
    }
    if !diff.added.is_empty() {
        parts.push(format!(
            "added {}",
            named(diff.added.iter().map(|i| &after.units[*i]))
        ));
    }
    if !diff.removed.is_empty() {
        parts.push(format!(
            "removed {}",
            named(diff.removed.iter().map(|i| &before.units[*i]))
        ));
    }
    if parts.is_empty() {
        "declarations".to_owned()
    } else {
        parts.join("; ")
    }
}

/// The run's manifest, written beside the archive at publication so a query
/// need not decompress the archive for one entry. Used only while the
/// archive's digest is the one it records.
const MANIFEST_CACHE_FILE: &str = "source-manifest.cache.json";
/// What each test executed, written by the first query that needs it;
/// `tests affected` reads it.
pub const EXECUTIONS_FILE: &str = "test-executions.json";
/// A JavaScript run's sources as they were when it was published, which its
/// execution record is placed in.
pub const RUN_SOURCES_FILE: &str = "run-sources.json.gz";
/// How long each test ran, kept as the run ends: what a splitter balances
/// parts by, and what the next Rust run schedules its longest cases first by.
pub const TEST_TIMES_FILE: &str = "test-times.json";

/// One test in `TEST_TIMES_FILE`: the file it is declared in, its name as
/// the run's execution record names it, and its milliseconds, its retries
/// summed, where its runner timed it. Every test the record names is listed,
/// so a run's test files are known without analysing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestTime {
    pub file: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Keep each of `results`' tests' times beside the published run. Only
/// useful, so a file that cannot be written is left out.
pub(crate) fn write_test_times<'r>(
    run_directory: &Path,
    results: impl IntoIterator<Item = &'r crate::coverage_report::RawTestResult>,
) {
    write_times(run_directory, &crate::coverage_report::test_times(results));
}

pub(crate) fn write_times(run_directory: &Path, times: &[TestTime]) {
    // fault-site: source-manifest.write-test-times
    let _ = fs::write(
        run_directory.join(TEST_TIMES_FILE),
        serde_json::to_vec(times).expect("plain data serializes"),
    );
}

/// The times kept beside `run`, when it kept them.
pub fn read_test_times(run: &StoredRun) -> Option<Vec<TestTime>> {
    let path = run.directory.join(TEST_TIMES_FILE);
    if !fs::symlink_metadata(&path).ok()?.file_type().is_file() {
        return None;
    }
    // fault-site: source-manifest.read-test-times
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}
/// The archive entry holding the run's source manifest.
pub use crate::source_capture::ARCHIVE_PATH;

#[derive(serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManifestCache {
    evidence_digest: String,
    manifest: InputManifest,
    #[serde(default)]
    statement_exclusions: Vec<Value>,
}
pub struct RunManifest {
    pub manifest: InputManifest,
    pub evidence_digest: String,
    pub statement_exclusions: Vec<Value>,
}
pub struct RunInputs {
    pub inputs: Inputs,
    pub stored: RunManifest,
}
impl std::ops::Deref for RunInputs {
    type Target = RunManifest;
    fn deref(&self) -> &RunManifest {
        &self.stored
    }
}
/// The run's manifest with the current checkout's sources, which must be the
/// run's own byte for byte: the files `needed` names are checked against the
/// run.
pub fn load_inputs_for(
    root: &Path,
    run: &StoredRun,
    needed: impl Fn(&str) -> bool,
) -> Result<RunInputs, String> {
    let stored = load_manifest(run)?;
    let inputs = crate::source_capture::current_sources_for(root, &stored.manifest, needed)?;
    Ok(RunInputs { inputs, stored })
}
pub fn load_manifest(run: &StoredRun) -> Result<RunManifest, String> {
    load_optional_manifest(run)?.ok_or_else(|| {
        "This run has no source manifest. Run tests once with this version of Supercov".into()
    })
}
/// Whether two runs were measured on the same files, byte for byte: each
/// names the same files, the sources, the tests and what they load, with
/// the same digests. Not where either has no manifest to say.
pub fn same_files(one: &StoredRun, other: &StoredRun) -> bool {
    let digests = |run: &StoredRun| {
        load_manifest(run).ok().map(|stored| {
            stored
                .manifest
                .files
                .into_iter()
                .map(|(file, fingerprint)| (file, fingerprint.sha256))
                .collect::<BTreeMap<_, _>>()
        })
    };
    digests(one).is_some_and(|files| Some(files) == digests(other))
}
/// An archive entry's name as its run wrote it. A merged run keeps each
/// parent's entries under `shards/<n>/`, and a parent that was itself merged
/// brings its own level along.
fn unsharded(path: &str) -> &str {
    let mut rest = path;
    while let Some((shard, inner)) = rest
        .strip_prefix("shards/")
        .and_then(|after| after.split_once('/'))
    {
        if shard.is_empty() || !shard.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        rest = inner;
    }
    rest
}
/// The one value every entry of this name holds. The runs a merge accepts
/// measured the same source, tests, dependencies and configuration, so each
/// recorded the same manifest and the merged run has one; a merged run whose
/// parents did not is not one run's code and is refused.
fn the_one(
    entries: &[crate::evidence_archive::EvidenceArchiveEntry],
    named: impl Fn(&str) -> bool,
) -> Result<Option<Value>, String> {
    let mut found: Option<(&[u8], Value)> = None;
    for entry in entries.iter().filter(|entry| named(&entry.path)) {
        match &found {
            Some((bytes, _)) if *bytes == entry.contents.as_slice() => {}
            Some((_, value)) => {
                let other: Value =
                    serde_json::from_slice(&entry.contents).map_err(|e| e.to_string())?;
                if other != *value {
                    return Err("The runs merged into this one recorded different source manifests; use one of them instead".into());
                }
            }
            None => {
                found = Some((
                    &entry.contents,
                    serde_json::from_slice(&entry.contents).map_err(|e| e.to_string())?,
                ));
            }
        }
    }
    Ok(found.map(|(_, value)| value))
}
fn load_optional_manifest(run: &StoredRun) -> Result<Option<RunManifest>, String> {
    let merged = run.metadata.merged == Some(true);
    let hex = |digest: [u8; 32]| {
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let (digest, _) =
        // fault-site: source-manifest.load-optional-manifest
        crate::run_store::file_sha256(&run.evidence_path).map_err(|e| e.to_string())?;
    let evidence_digest = hex(digest);
    if let Some(cached) = fs::read(run.directory.join(MANIFEST_CACHE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ManifestCache>(&bytes).ok())
        .filter(|cached| cached.evidence_digest == evidence_digest)
        .filter(|cached| validate_manifest(&cached.manifest).is_ok())
    {
        return Ok(Some(RunManifest {
            manifest: cached.manifest,
            evidence_digest,
            statement_exclusions: cached.statement_exclusions,
        }));
    }
    let named = |path: &str, name: &str| {
        if merged {
            unsharded(path) == name
        } else {
            path == name
        }
    };
    // Named by the bytes the entries were read from, whatever the file holds
    // by the time they are parsed.
    let mut entries = Vec::new();
    let read = read_archive_each(
        &run.evidence_path,
        |path| named(path, ARCHIVE_PATH) || named(path, "statement-exclusions.json"),
        |entry| {
            entries.push(entry);
            Ok(())
        },
    )
    .map_err(|e| e.to_string())?;
    let evidence_digest = hex(read.sha256);
    let Some(value) = the_one(&entries, |path| named(path, ARCHIVE_PATH))? else {
        return Ok(None);
    };
    if value["schemaVersion"].as_u64() != Some(u64::from(MANIFEST_SCHEMA)) {
        return Err(
            "Unsupported source manifest schema; rerun tests with this version of Supercov".into(),
        );
    }
    let manifest = serde_json::from_value::<InputManifest>(value).map_err(|e| e.to_string())?;
    validate_manifest(&manifest)?;
    Ok(Some(RunManifest {
        manifest,
        evidence_digest,
        statement_exclusions: statement_exclusions_in(&entries, |path| {
            named(path, "statement-exclusions.json")
        })?,
    }))
}
fn validate_manifest(manifest: &InputManifest) -> Result<(), String> {
    if manifest.files.iter().any(|(p, f)| {
        !local_path(p) || f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err("Invalid source manifest".into());
    }
    Ok(())
}

/// The manifest a run archived, from the inputs the frontend archived it
/// from and the digest publication took of the archive: what reading the
/// archive back would give, without decompressing it to find one entry.
pub(crate) fn archived_manifest(
    manifest: InputManifest,
    evidence_digest: String,
    statement_exclusions: Result<Vec<Value>, String>,
) -> Result<RunManifest, String> {
    validate_manifest(&manifest)?;
    Ok(RunManifest {
        manifest,
        evidence_digest,
        statement_exclusions: statement_exclusions?,
    })
}

/// The statement exclusions a run's own entries archive, as reading the
/// archive back gives them; an error where reading it back would fail.
pub(crate) fn archived_statement_exclusions(
    entries: &[crate::evidence_archive::EvidenceArchiveEntry],
) -> Result<Vec<Value>, String> {
    statement_exclusions_in(entries, |path| path == "statement-exclusions.json")
}

fn statement_exclusions_in(
    entries: &[crate::evidence_archive::EvidenceArchiveEntry],
    named: impl Fn(&str) -> bool,
) -> Result<Vec<Value>, String> {
    Ok(the_one(entries, named)?
        .map(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or_default())
}
/// Write the run's manifest cache, and the sources a JavaScript run keeps,
/// into the unpublished run directory; the lifecycle publishes them with the
/// run in one rename. What each test ran is recorded by the first query that
/// asks (`executions_of`). Merged runs and archives without a manifest have
/// neither.
pub(crate) fn prepare_publication_with(
    root: &Path,
    directory: &Path,
    metadata: &RunMetadata,
    archived: Option<RunManifest>,
    packed_sources: Option<Vec<u8>>,
) -> Result<(), String> {
    if metadata.merged == Some(true) {
        return Ok(());
    }
    let run = StoredRun {
        id: metadata.id.clone(),
        directory: directory.into(),
        evidence_path: directory.join("evidence.raw.gz"),
        metadata_path: directory.join("run.json"),
        query_index_path: directory.join(crate::run_store::RUST_QUERY_INDEX_FILE),
        metadata: metadata.clone(),
    };
    let input = match archived {
        Some(input) => input,
        None => match load_optional_manifest(&run)? {
            Some(input) => input,
            None => return Ok(()),
        },
    };
    // Sources that changed while the tests ran may have been measured as
    // either: they are not kept, and the run has no record of what each test
    // ran.
    if let Some(packed) = packed_sources
        && crate::source_capture::current_sources(root, &input.manifest).is_ok()
    {
        // fault-site: source-manifest.write-packed-sources
        fs::write(run.directory.join(RUN_SOURCES_FILE), packed).map_err(|e| e.to_string())?;
    }
    // A cache, so not synced: a run that cannot write it, or whose machine
    // stopped before it reached the disk, is read from its archive instead.
    let cache = serde_json::to_vec(&ManifestCache {
        evidence_digest: input.evidence_digest,
        manifest: input.manifest,
        statement_exclusions: input.statement_exclusions,
    })
    .expect("plain data serializes");
    // fault-site: source-manifest.write-json
    let _ = fs::write(run.directory.join(MANIFEST_CACHE_FILE), cache);
    Ok(())
}

fn read_gzipped_json<T: serde::de::DeserializeOwned>(run: &StoredRun, name: &str) -> Option<T> {
    // fault-site: source-manifest.read-gzipped-json
    let file = fs::open(run.directory.join(name)).ok()?;
    serde_json::from_reader(flate2::read::GzDecoder::new(std::io::BufReader::new(file))).ok()
}

/// What each of `run`'s tests ran: the record kept beside it, or, the first
/// time it is asked for, worked out from its evidence and kept. `None` for a
/// merge, whose parts hold the records, and for a run whose evidence does
/// not analyse or whose JavaScript sources were not kept.
pub fn executions_of(run: &StoredRun) -> Option<Executions> {
    let path = run.directory.join(EXECUTIONS_FILE);
    // fault-site: source-manifest.executions-of.read
    if let Some(record) = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        return Some(record);
    }
    if run.metadata.merged == Some(true) {
        return None;
    }
    let input = load_manifest(run).ok()?;
    let sources = read_gzipped_json::<Files>(run, RUN_SOURCES_FILE);
    let record = executions(&coverage(run).ok()?, &input.manifest, sources.as_ref())?;
    // Kept as a whole file or not at all: queries may ask side by side.
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temporary = run.directory.join(format!(
        ".{EXECUTIONS_FILE}.{}.{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut bytes = serde_json::to_vec(&record).expect("plain data serializes");
    bytes.push(b'\n');
    // fault-site: source-manifest.executions-of.write
    let written = fs::write(&temporary, bytes);
    // fault-site: source-manifest.executions-of.rename
    let kept = written.and_then(|()| fs::rename(&temporary, &path));
    if kept.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Some(record)
}
/// Each test's execution, placed in the declarations of the run's own
/// manifest: for every probe a test fired, the innermost unit holding it.
/// Also which units hold a probe at all, per file, since only a change
/// confined to such units can be said to have missed a test. Sources are
/// needed to place JavaScript columns; without them there is no record.
pub fn executions(
    coverage: &CoverageReport,
    manifest: &InputManifest,
    sources: Option<&Files>,
) -> Option<Executions> {
    // Each point's file, by index into `files`, and unit. Hits are looked up
    // millions of times on a large run, so the lookup hashes with Fx and a
    // test's hits are grouped by file index before any name is copied.
    let mut located: crate::interned::FastMap<&str, (usize, usize)> = Default::default();
    let mut files: Vec<&str> = Vec::new();
    let mut file_indexes: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut probed: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    // Where each source's lines start, found once per file: walking the file
    // for each of its points was most of publishing a run that ran no test.
    let mut line_starts_by_file: crate::interned::FastMap<&str, Vec<usize>> = Default::default();
    for point in &coverage.view.points {
        let meta = &point.meta;
        let Some(code) = manifest
            .files
            .get(&meta.file)
            .and_then(|fingerprint| fingerprint.code.as_ref())
        else {
            continue;
        };
        let column = if manifest.language == "javascript" {
            let source = sources?.get(&meta.file)?;
            let starts = line_starts_by_file
                .entry(meta.file.as_str())
                .or_insert_with(|| line_starts(source));
            let Some(column) =
                byte_column_in(source, starts, meta.line, meta.column, &manifest.language)
            else {
                continue;
            };
            column
        } else {
            meta.column + 1
        };
        let unit = code.unit_at(meta.line, column);
        let file = *file_indexes.entry(meta.file.as_str()).or_insert_with(|| {
            files.push(meta.file.as_str());
            files.len() - 1
        });
        located.insert(meta.id.as_str(), (file, unit));
        if code.units[unit].is_code() {
            probed.entry(meta.file.clone()).or_default().insert(unit);
        }
    }
    // Everything the run reached, whoever reached it. Collected before the
    // per-test loop because the record that holds what no test could be
    // credited with has no test file, and the loop below skips it -- which is
    // exactly the record a parallel suite's coverage lives in.
    let mut covered_by_file = vec![Vec::new(); files.len()];
    for test in &coverage.view.tests {
        for hit in &test.hits {
            if let Some((file, unit)) = located.get(hit.as_str()) {
                covered_by_file[*file].push(*unit);
            }
        }
    }
    let covered = files
        .iter()
        .zip(covered_by_file)
        .filter(|(_, units)| !units.is_empty())
        .map(|(file, units)| {
            (
                (*file).to_owned(),
                units.into_iter().collect::<BTreeSet<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();

    let mut tests: BTreeMap<TestSelector, Execution> = BTreeMap::new();
    for test in &coverage.view.tests {
        let Some(file) = &test.file else {
            continue;
        };
        let selector = TestSelector {
            file: file.clone(),
            name: test.name.clone(),
        };
        let record = tests.entry(selector.clone()).or_insert_with(|| Execution {
            test: selector,
            passed: false,
            skipped: true,
            files: BTreeMap::new(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.to_owned(),
            duration_ms: None,
        });
        record.passed |= test.outcome == "passed";
        if let Some(ms) = test.duration_ms {
            record.duration_ms = Some(record.duration_ms.unwrap_or(0) + ms);
        }
        record.skipped &= test.outcome == "skipped";
        // One name can be recorded more than once -- retries, a test declared
        // in two files -- and a single incomplete appearance is enough to make
        // the whole record's file list a lower bound.
        if !crate::coverage_report::coverage_is_complete(&record.attribution) {
            // already the weaker claim
        } else if !crate::coverage_report::coverage_is_complete(&test.attribution) {
            record.attribution = test.attribution.clone();
        }
        let mut reached = test
            .hits
            .iter()
            .filter_map(|hit| located.get(hit.as_str()).copied())
            .collect::<Vec<_>>();
        reached.sort_unstable();
        for group in reached.chunk_by(|left, right| left.0 == right.0) {
            record
                .files
                .entry(files[group[0].0].to_owned())
                .or_default()
                .extend(group.iter().map(|(_, unit)| *unit));
        }
    }
    let mut tests = tests.into_values().collect::<Vec<_>>();
    for record in &mut tests {
        for units in record.files.values_mut() {
            units.sort_unstable();
            units.dedup();
        }
    }
    Some(Executions {
        tests,
        probed: probed
            .into_iter()
            .map(|(file, units)| (file, units.into_iter().collect()))
            .collect(),
        covered: covered
            .into_iter()
            .map(|(file, units)| (file, units.into_iter().collect()))
            .collect(),
    })
}
/// Which of a run's tests the current checkout's changes could have reached,
/// from what each test executed and what has changed since, declaration by
/// declaration. A test is affected by a change in code it ran, in its test
/// file, or in a file it ran code in whose declarations changed shape; not by
/// a change confined to code it never ran; not by comments or blank lines. A
/// test that did not pass is listed as affected regardless: it has a result to
/// establish. What this cannot see is a file the run never captured -- a file
/// added since -- and the run's dependencies and configuration, which the
/// working-tree check answers for.
/// The files a run's tests are written in, where the run recorded what each
/// of its tests ran.
pub fn test_files(run: &StoredRun) -> Option<BTreeSet<String>> {
    // The tests a run kept as it ended are the ones its record names: a run
    // no query has asked is not analysed to learn them.
    if fs::symlink_metadata(run.directory.join(EXECUTIONS_FILE)).is_err()
        && let Some(times) = read_test_times(run)
    {
        return Some(times.into_iter().map(|time| time.file).collect());
    }
    let executions = executions_of(run)?;
    Some(
        executions
            .tests
            .into_iter()
            .map(|record| record.test.file)
            .collect(),
    )
}

/// The files, of those a run was recorded with, that are not as they were.
pub fn changed_files(recorded: &FileManifest, now: impl Fn(&str) -> Option<String>) -> Vec<String> {
    recorded
        .iter()
        .filter(|(file, was)| now(file).as_deref() != Some(was.sha256.as_str()))
        .map(|(file, _)| file.clone())
        .collect()
}

/// `tests affected` of a merged run: each run it was merged from answers for
/// its own tests, and a test in several of them is one test, affected where
/// any of them says so -- as a test failed in either run is failed in the
/// merge.
fn affected_tests_of_merge(
    root: &Path,
    run: &StoredRun,
    current: &mut CurrentSources,
) -> Result<Value, String> {
    let parents = run
        .metadata
        .parents
        .as_deref()
        .filter(|parents| !parents.is_empty())
        .ok_or("This merged run does not say which runs it was merged from")?;
    let inventory = crate::run_store::discover_runs(root).map_err(|error| error.to_string())?;
    // Where a test is answered: affected outranks undetermined, which
    // outranks unaffected.
    const BUCKETS: [&str; 3] = ["affected", "undetermined", "unaffected"];
    let mut tests = BTreeMap::<(String, String), (usize, Value)>::new();
    let mut changed = BTreeMap::<String, Value>::new();
    let mut beyond = BTreeSet::<String>::new();
    let mut unmeasured = BTreeSet::<String>::new();
    // Each added source, and the files that import it in any part.
    let mut new_files = BTreeMap::<String, BTreeSet<String>>::new();
    let mut meaning = Value::Null;
    // Not empty, as just checked.
    parents.iter().try_for_each(|parent| -> Result<(), String> {
        let Some(stored) = crate::run_store::merged_part(&inventory, run, parent) else {
            return Err(format!(
                "Run {} was merged from {parent}, which is no longer stored, and a merge is answered from the runs it was merged from; a merge made by a Supercov before 4.29.14 does not hold them. Merge the runs again, or measure the suite again",
                run.id
            ));
        };
        let report = affected_in(root, &stored, current)?;
        for (rank, bucket) in BUCKETS.iter().enumerate() {
            for test in report[*bucket].as_array().into_iter().flatten() {
                let key = (
                    test["file"].as_str().unwrap_or_default().to_owned(),
                    test["name"].as_str().unwrap_or_default().to_owned(),
                );
                match tests.get_mut(&key) {
                    Some((held, _)) if *held < rank => {}
                    Some((held, entry)) if *held == rank => {
                        let mut reasons = entry["reasons"].as_array().cloned().unwrap_or_default();
                        for reason in test["reasons"].as_array().into_iter().flatten() {
                            if !reasons.contains(reason) {
                                reasons.push(reason.clone());
                            }
                        }
                        entry["reasons"] = Value::Array(reasons);
                    }
                    _ => {
                        tests.insert(key, (rank, test.clone()));
                    }
                }
            }
        }
        // `affected_tests` names the file of every entry it writes.
        for file in report["changedFiles"].as_array().into_iter().flatten() {
            changed
                .entry(file["file"].as_str().unwrap_or_default().to_owned())
                .or_insert_with(|| file.clone());
        }
        beyond.extend(
            report["beyondTheRun"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
        unmeasured.extend(
            report["unmeasured"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
        for file in report["newFiles"].as_array().into_iter().flatten() {
            new_files
                .entry(file["file"].as_str().unwrap_or_default().to_owned())
                .or_default()
                .extend(
                    file["importedBy"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
        }
        if meaning.is_null() {
            meaning = report["meaning"].clone();
        }
        Ok(())
    })?;
    let mut buckets = BUCKETS.map(|_| Vec::new());
    // Each run merged has a test at least.
    tests.into_values().for_each(|(rank, test)| {
        buckets[rank].push(test);
    });
    // Most likely to fail first, as within one run.
    buckets[..2].iter_mut().for_each(|bucket| {
        bucket.sort_by_key(|entry| std::cmp::Reverse(entry["nameMatch"].as_u64().unwrap_or(0)));
    });
    let [affected, undetermined, unaffected] = buckets;
    let total = affected.len() + undetermined.len() + unaffected.len();
    Ok(json!({
        "run": run.id,
        "mergedFrom": parents,
        "summary": {
            "tests": total,
            "affected": affected.len(),
            "undetermined": undetermined.len(),
            "unaffected": unaffected.len(),
            "changedFiles": changed.len(),
        },
        "affected": affected,
        "undetermined": undetermined,
        "unaffected": unaffected,
        "changedFiles": changed.into_values().collect::<Vec<_>>(),
        "beyondTheRun": beyond,
        "unmeasured": unmeasured,
        "newFiles": new_files
            .into_iter()
            .map(|(file, importers)| if importers.is_empty() {
                json!({"file": file, "reach": "unknown, new file"})
            } else {
                json!({"file": file, "importedBy": importers})
            })
            .collect::<Vec<_>>(),
        "meaning": meaning,
    }))
}

/// Why a test that failed in the run is affected: what it ran was cut short,
/// so its record bounds nothing.
pub const DID_NOT_PASS: &str = "did not pass in the run";

pub fn affected_tests(root: &Path, run: &StoredRun) -> Result<Value, String> {
    // A merge can have many parts that measured the same files. Parse
    // today's checkout once per query, comparing it with each part's own
    // manifest and probes, including the parts of a nested merge.
    affected_in(root, run, &mut CurrentSources::default())
}

#[derive(Default)]
struct CurrentSources {
    files: FileManifest,
    rust: BTreeMap<String, RustFile>,
}

struct RustFile {
    source: String,
    outline: std::cell::OnceCell<crate::rust_reads::Outline>,
}

impl RustFile {
    // The positions of embedded files refer to the very text parsed.
    // Keep both together and only parse files the query needs.
    fn get<'a>(files: &'a mut BTreeMap<String, Self>, root: &Path, file: &str) -> &'a Self {
        files.entry(file.to_owned()).or_insert_with(|| Self {
            source: fs::read_to_string(root.join(file)).unwrap_or_default(),
            outline: std::cell::OnceCell::new(),
        })
    }

    fn outline(&self) -> &crate::rust_reads::Outline {
        self.outline
            .get_or_init(|| crate::rust_reads::outline(&self.source).unwrap_or_default())
    }
}

fn affected_in(
    root: &Path,
    run: &StoredRun,
    current: &mut CurrentSources,
) -> Result<Value, String> {
    // What each test ran is recorded by the first query that asks, beside
    // the code it ran, and a merge records nothing: its parts hold the
    // records, and a merge is answered from them when asked.
    if run.metadata.merged == Some(true) {
        return affected_tests_of_merge(root, run, current);
    }
    let stored = load_manifest(run)?;
    let executions = executions_of(run).ok_or(
        "This run has no per-test execution record; rerun tests with this version of Supercov",
    )?;
    let executions = &executions;
    // fault-site: source-manifest.affected-tests.canonicalize-simplified
    let root = crate::workspace::canonicalize_simplified(root).map_err(|e| e.to_string())?;
    let manifest = &stored.manifest;
    let now = &mut current.files;
    for file in manifest.files.keys() {
        if now.contains_key(file) {
            continue;
        }
        let path = root.join(file);
        let Ok(canonical) = crate::workspace::canonicalize_simplified(&path) else {
            continue;
        };
        if !canonical.starts_with(&root) || !canonical.is_file() {
            continue;
        }
        // fault-site: source-manifest.affected-tests.read-to-string
        if let Ok(text) = fs::read_to_string(canonical) {
            now.insert(file.clone(), FileFingerprint::read(file, &text));
        }
    }
    let changes = manifest
        .files
        .keys()
        .filter_map(|file| {
            file_change(
                manifest.files.get(file),
                now.get(file),
                executions.probed.get(file).map(Vec::as_slice),
            )
            .map(|change| (file.as_str(), change))
        })
        .collect::<BTreeMap<_, _>>();
    let files = changes
        .iter()
        .filter_map(|(file, change)| {
            let (kind, detail) = match change {
                FileChange::Same | FileChange::Added => return None,
                FileChange::CommentsOnly => ("formatting", None),
                FileChange::Removed => ("removed", None),
                FileChange::Bytes => ("changed", None),
                FileChange::Code {
                    before,
                    after,
                    diff,
                    narrow,
                } => (
                    if *narrow { "bodies" } else { "declarations" },
                    Some(describe(before, after, diff)),
                ),
            };
            Some(json!({"file":file,"change":kind,"detail":detail}))
        })
        .collect::<Vec<_>>();
    // What a test whose own reach is unknown could have reached.
    //
    // Nothing can narrow such a test below the run it ran in, and nothing
    // needs to go wider: its reach is bounded above by what the run covered.
    // So a change inside that bound could have reached it, and a change
    // outside it -- code no test in the run ever ran, a file added since --
    // could not have reached any test, this one included.
    //
    // That is a real narrowing rather than "always affected". It is also the
    // only safe direction: reading an empty file list as "this change missed
    // it" is what let a change to code every test exercised report `0 of 2
    // tests affected` and exit 0, which an agent running only affected tests
    // would act on by running nothing.
    let beyond_the_run = changes
        .iter()
        .filter_map(|(file, change)| match change {
            FileChange::Same | FileChange::CommentsOnly | FileChange::Added => None,
            FileChange::Removed => Some(format!("{file} removed (the run covered code in it)")),
            FileChange::Bytes => Some(format!("{file} changed (the run covered code in it)")),
            FileChange::Code { before, diff, .. } => {
                // Unit by unit rather than file by file: a function no test
                // ran sits in the same file as the ones they did, so asking
                // whether the file was covered would make every change to it
                // reach every test.
                let code = manifest.files.get(*file).and_then(|f| f.code.as_ref());
                let reached = executions
                    .covered
                    .get(*file)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .flat_map(|unit| match code {
                        Some(code) if *unit < code.units.len() => {
                            code.ancestors(*unit).collect::<Vec<_>>()
                        }
                        _ => vec![*unit],
                    })
                    .collect::<BTreeSet<_>>();
                let hit = diff
                    .changed
                    .iter()
                    .filter(|unit| reached.contains(unit))
                    .filter_map(|unit| before.units.get(*unit))
                    .collect::<Vec<_>>();
                (!hit.is_empty())
                    .then(|| format!("{file}: {} changed (the run covered it)", named(hit)))
            }
        })
        .collect::<Vec<_>>();

    // A JVM class's static initializer runs once per process and is credited
    // to the first test to load the class, so a test that only reads a static
    // field it set ran nothing recorded in that file. For a change to a
    // class's declarations, a test whose own file names the class is affected
    // too. (A module's top level in Python, Ruby, JavaScript or Go runs once
    // as well, but replaying their histories missed no failing test there and
    // the same rule grew dry-inflector's selection from 73% to 90% of its
    // tests, so it is the JVM's alone.)
    // Files tests load that nothing probes -- helpers, fixtures, support code
    // beside the tests -- and that changed. No record says which test ran
    // them, so a test is affected when its own file loads one: read from its
    // imports where Supercov reads them, and otherwise by any change. Without
    // this a helper every test called changing left every test unaffected.
    let own_tests = executions
        .tests
        .iter()
        .map(|record| record.test.file.clone())
        .collect::<BTreeSet<_>>();
    let known_tests = crate::run_store::discover_runs(&root)
        .map(|inventory| {
            inventory
                .runs
                .iter()
                .filter_map(test_files)
                .flatten()
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default()
        .union(&own_tests)
        .cloned()
        .collect::<BTreeSet<_>>();
    // What is measured, where the run's coverage manifest says: everything
    // else first-party is a helper. Where it does not, only files beside the
    // tests are; a measured file's top level changing is judged by what each
    // test ran, above.
    let measured = read_archive_selected(&run.evidence_path, |path| path == "manifest.json")
        .ok()
        .and_then(|entries| entries.into_iter().next())
        .and_then(|entry| serde_json::from_slice::<Value>(&entry.contents).ok())
        .and_then(|manifest| {
            Some(
                manifest["scope"]["entries"]
                    .as_array()?
                    .iter()
                    .filter(|entry| entry["status"] == "included")
                    .filter_map(|entry| entry["file"].as_str().map(str::to_owned))
                    .collect::<BTreeSet<_>>(),
            )
        });
    let helper = |file: &str| match &measured {
        Some(measured) => !measured.contains(file),
        None => crate::run_currency::beside_the_tests(file),
    };
    // Files measured Rust source embeds (`include_str!`): a change to one is a
    // change to the declaration that embeds it, and reaches the tests that
    // ran that declaration -- or, embedded in a constant or a table no probe
    // sits in, the tests that ran code in its file.
    let embedded = embedded_files(&root, manifest, now, &mut current.rust, &changes, |file| {
        !helper(file)
    });
    // Changed code no probe of the run measured: the build that ran the tests
    // never compiled it (another platform's, a feature left off) or ran it
    // only while compiling (a `const fn`). No test's record can say what it
    // reaches.
    let unmeasured = changes
        .iter()
        .filter(|(file, _)| !helper(file) && file.ends_with(".rs"))
        .flat_map(|(file, change)| {
            let probed = executions.probed.get(*file);
            match change {
                FileChange::Code { before, diff, .. } => diff
                    .changed
                    .iter()
                    .chain(&diff.removed)
                    .filter(|unit| before.units[**unit].is_code())
                    .filter(|unit| !test_code(&root, file, &before.units[**unit].path))
                    .filter(|unit| !probed.is_some_and(|probed| probed.contains(unit)))
                    .map(|unit| format!("{file}: {}", before.units[*unit].describe()))
                    .collect(),
                FileChange::Bytes | FileChange::Removed if probed.is_none() => {
                    vec![format!("{file} (no probe of the run measured it)")]
                }
                _ => Vec::new(),
            }
        })
        .collect::<Vec<_>>();
    // Measured Rust files whose change is confined to test code: the
    // `#[cfg(test)]` modules and `#[test]` functions no probe measures. Each
    // maps to those modules' and functions' paths in the crate, which is how
    // a unit test's record names it.
    let test_only = changes
        .iter()
        .filter(|(file, _)| file.ends_with(".rs") && !helper(file))
        .filter_map(|(file, change)| {
            let FileChange::Code {
                before,
                after,
                diff,
                ..
            } = change
            else {
                return None;
            };
            let outline = RustFile::get(&mut current.rust, &root, file).outline();
            let tests = outline
                .test_modules
                .iter()
                .cloned()
                .chain(
                    outline
                        .functions
                        .iter()
                        .filter(|f| f.test)
                        .map(|f| f.path.clone()),
                )
                .collect::<Vec<_>>();
            let is_test = |path: &str| {
                tests
                    .iter()
                    .any(|test| path == test || path.starts_with(&format!("{test}::")))
            };
            // A declaration added or removed changes the one holding it, so
            // what changed and what went say where every addition is too.
            let confined = diff
                .changed
                .iter()
                .chain(&diff.removed)
                .all(|unit| is_test(&before.units[*unit].path));
            let module = rust_module_path(file);
            // The test code the change is in: each module or test it touched.
            let moved = diff
                .changed
                .iter()
                .chain(&diff.removed)
                .map(|unit| before.units[*unit].path.as_str())
                .chain(
                    diff.added
                        .iter()
                        .map(|unit| after.units[*unit].path.as_str()),
                )
                .collect::<Vec<_>>();
            confined.then(|| {
                (
                    *file,
                    tests
                        .iter()
                        .filter(|test| {
                            moved
                                .iter()
                                .any(|path| path == test || path.starts_with(&format!("{test}::")))
                        })
                        .map(|test| {
                            if module.is_empty() {
                                test.clone()
                            } else {
                                format!("{module}::{test}")
                            }
                        })
                        .collect::<Vec<_>>(),
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    // Files whose only change is functions they gained (`only_added`): code
    // written before they existed cannot have run them, so they reach no
    // test of the run -- not one that ran the file's other code, nor one
    // written in it (a new `func TestX` or `def test_x` beside it).
    let gained = changes
        .iter()
        .filter_map(|(file, change)| match change {
            FileChange::Code { before, .. } => fs::read_to_string(root.join(file))
                .ok()
                .and_then(|text| crate::source_units::only_added(before, file, &text))
                .map(|_| *file),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let helpers = changes
        .iter()
        .filter(|(file, change)| {
            !matches!(
                change,
                FileChange::Same | FileChange::CommentsOnly | FileChange::Added
            ) && !known_tests.contains(**file)
                && !embedded.contains_key(**file)
                && helper(file)
                && !crate::run_currency::configuration_file(file)
                && !crate::run_currency::dependency_file(file)
        })
        // A change that only adds functions reaches no test written before.
        .filter(|(file, _)| !gained.contains(**file))
        .map(|(file, change)| {
            let what = match change {
                FileChange::Code {
                    before,
                    after,
                    diff,
                    ..
                } => {
                    format!("{file} changed: {}", describe(before, after, diff))
                }
                FileChange::Removed => format!("{file} removed"),
                _ => format!("{file} changed"),
            };
            (*file, what)
        })
        .collect::<Vec<_>>();
    let checkout =
        (!helpers.is_empty()).then(|| crate::run_currency::Checkout::new(&root, &known_tests));
    let ran = (!helpers.is_empty()).then(|| crate::run_currency::Ran::of(run));
    let configurations = manifest
        .files
        .keys()
        .filter(|file| crate::run_currency::configuration_file(file))
        .cloned()
        .collect::<Vec<_>>();
    let mut loads_of = BTreeMap::<String, Option<crate::test_loads::Loads>>::new();
    // A Rust test's loads are its own (what it names), and what every Rust
    // test names together places a helper as an import by some test would.
    let mut rust_siblings = BTreeMap::<&str, BTreeSet<String>>::new();
    for record in &executions.tests {
        if let Some(name) = rust_test_name(record) {
            rust_siblings
                .entry(record.test.file.as_str())
                .or_default()
                .insert(name.to_owned());
        }
    }
    let mut rust_placed = crate::test_loads::Loads::default();
    if let Some(checkout) = &checkout {
        executions
            .tests
            .iter()
            .filter_map(|record| rust_test_name(record).map(|name| (record, name)))
            .for_each(|(record, name)| {
                let loads = checkout.rust_test_loads(
                    &record.test.file,
                    name,
                    &rust_siblings[record.test.file.as_str()],
                );
                rust_placed.files.extend(loads.files.iter().cloned());
                rust_placed
                    .directories
                    .extend(loads.directories.iter().cloned());
                loads_of.insert(rust_key(record), Some(loads));
            });
    }
    let places = |checkout: &crate::run_currency::Checkout<'_>, file: &str| {
        checkout.places(file) || rust_placed.includes(file)
    };
    // Where the run's own runners are configured: what they may load from
    // where no import shows it (a script, a fixture another program reads)
    // is in their tree, not in another runner's.
    let own_trees = ran
        .as_ref()
        .and_then(|ran| ran.runners.as_ref())
        .map(|runners| {
            configurations
                .iter()
                .filter(|file| {
                    crate::test_loads::configuration_runner(file)
                        .is_some_and(|runner| runners.contains(runner))
                })
                .map(|file| file.rsplit_once('/').map_or("", |(directory, _)| directory))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // Whether a helper no import places could have been loaded by the
    // run's tests. A run that kept what its processes loaded and read
    // (`SupportReach::loaded`) says: one of them did, or it is in the tree
    // of a runner of the run. A changed test or helper of another runner's
    // suite is neither. Without that evidence, any test may have.
    let may_load = |file: &str| match ran
        .as_ref()
        .and_then(|ran| ran.support.as_ref())
        .and_then(|support| support.loaded.as_ref())
    {
        Some(loaded) => {
            loaded.contains(file)
                || own_trees.iter().any(|directory| {
                    directory.is_empty()
                        || file
                            .strip_prefix(directory)
                            .is_some_and(|rest| rest.starts_with('/'))
                })
        }
        None => true,
    };
    let named_by_tests = named_by_tests(&changes);
    let mut test_sources = BTreeMap::<&str, Option<String>>::new();
    let added = added_sources(&root, run, manifest, executions);

    // What a C or C++ header says is a part of every file that includes it,
    // and only its functions are run in the header itself.
    let reshaped = changes.iter().filter_map(|(file, change)| {
        let said = match change {
            FileChange::Removed => format!("{file} removed"),
            FileChange::Bytes => format!("{file} changed"),
            FileChange::Code {
                before,
                after,
                diff,
                narrow: false,
            } => format!("{file}: {} changed", describe(before, after, diff)),
            _ => return None,
        };
        Some((*file, said))
    });
    let reshaped = reshaped.collect::<BTreeMap<_, _>>();
    let includers = crate::cpp_outline::includers(
        &root,
        manifest.files.keys().map(String::as_str),
        reshaped.keys().copied(),
    );

    let mut affected = Vec::new();
    let mut undetermined = Vec::new();
    let mut unaffected = Vec::new();
    for record in &executions.tests {
        let mut reasons = Vec::new();
        // The changed declarations this test ran, where: what they held in
        // the run (their own lines, nested declarations aside) and where
        // they are now, so a caller can say which of their statements the
        // test is known to check.
        let mut changed_code = Vec::new();
        if !record.passed {
            reasons.push(DID_NOT_PASS.to_owned());
        }
        // A Rust unit test is recorded under its crate's root, and written in
        // the module file its path leads to: that file is its own.
        let own_file = rust_test_name(record).map_or_else(
            || record.test.file.clone(),
            |name| crate::test_loads::rust_test_place(&root, &record.test.file, name).0,
        );
        let in_test_code = test_only.get(own_file.as_str()).map(|module| {
            rust_test_name(record).is_some_and(|name| {
                module
                    .iter()
                    .any(|path| name == path || name.starts_with(&format!("{path}::")))
            })
        });
        match in_test_code {
            Some(true) => reasons.push(format!(
                "{own_file}: its test code changed (this test is in it)"
            )),
            Some(false) => {}
            None if gained.contains(own_file.as_str()) => {}
            None => test_file_reasons(changes.get(own_file.as_str()), &mut reasons),
        }
        for (file, units) in &record.files {
            // A change to a Rust file's test code alone reaches the tests in
            // it, said above, and no test that only ran the file's other code.
            if test_only.contains_key(file.as_str()) || gained.contains(file.as_str()) {
                continue;
            }
            let code = manifest.files.get(file).and_then(|f| f.code.as_ref());
            let ran = units
                .iter()
                .flat_map(|unit| match code {
                    Some(code) if *unit < code.units.len() => {
                        code.ancestors(*unit).collect::<Vec<_>>()
                    }
                    _ => vec![*unit],
                })
                .collect::<BTreeSet<_>>();
            match changes.get(file.as_str()) {
                None | Some(FileChange::Same | FileChange::CommentsOnly | FileChange::Added) => {}
                Some(FileChange::Removed) => {
                    reasons.push(format!("{file} removed (this test ran code in it)"));
                }
                Some(FileChange::Bytes) => {
                    reasons.push(format!("{file} changed (this test ran code in it)"));
                }
                Some(FileChange::Code {
                    before,
                    after,
                    diff,
                    narrow,
                }) => {
                    if *narrow {
                        let hit = diff
                            .changed
                            .iter()
                            .filter(|i| ran.contains(i))
                            .map(|i| &before.units[*i])
                            .collect::<Vec<_>>();
                        let now = after.by_path();
                        for index in diff.changed.iter().filter(|i| ran.contains(i)) {
                            let unit = &before.units[*index];
                            changed_code.push(json!({
                                "file": file,
                                "declaration": unit.path,
                                "own": own_lines(before, *index),
                                "now": now.get(unit.path.as_str()).map(|u| [u.line, u.end_line]),
                            }));
                        }
                        if !hit.is_empty() {
                            reasons
                                .push(format!("{file}: {} changed (this test ran it)", named(hit)));
                        }
                    } else {
                        reasons.push(format!(
                            "{file}: {} changed (this test ran code in this file)",
                            describe(before, after, diff)
                        ));
                    }
                }
            }
        }
        if let (Some(checkout), Some(ran)) = (&checkout, &ran) {
            let key = rust_test_name(record)
                .map_or_else(|| record.test.file.clone(), |_| rust_key(record));
            let loads = loads_of.entry(key).or_insert_with(|| {
                checkout.loads(
                    &BTreeSet::from([record.test.file.clone()]),
                    ran.runners.as_ref(),
                    &configurations,
                )
            });
            // There are helpers: the checkout and the run are read for them.
            helpers.iter().for_each(|(file, what)| {
                // A file a process that served the run's tests loaded -- a
                // mock server's -- reached those tests and no others.
                let served_by = ran.support.as_ref().and_then(|support| {
                    let tests = support.files.get(*file)?;
                    Some(tests.iter().any(|test| {
                        support
                            .names
                            .get(test)
                            .is_some_and(|name| *name == record.test.name)
                    }))
                });
                let imported =
                    matches!(loads, Some(loads) if loads.open.is_none() && loads.includes(file));
                if let Some(served) = served_by
                    && !imported
                {
                    if served {
                        reasons.push(format!("{what} (a server that served this test loaded it)"));
                    }
                    return;
                }
                let loaded = match loads {
                    Some(loads) if loads.open.is_none() => {
                        loads.includes(file) || (!places(checkout, file) && may_load(file))
                    }
                    _ => may_load(file),
                };
                if loaded {
                    reasons.push(match loads {
                        Some(loads) if loads.open.is_none() && loads.includes(file) => {
                            format!("{what} (this test's file loads it)")
                        }
                        _ => format!("{what} (a file tests may load)"),
                    });
                }
            });
        }
        for (asset, (source, unit, what)) in &embedded {
            let Some(ran) = record.files.get(source) else {
                continue;
            };
            let code = manifest.files.get(source).and_then(|f| f.code.as_ref());
            let reached = match code {
                Some(code) if code.units[*unit].is_code() => ran
                    .iter()
                    .filter(|ran| **ran < code.units.len())
                    .any(|ran| code.ancestors(*ran).any(|a| a == *unit)),
                _ => true,
            };
            if reached {
                reasons.push(format!(
                    "{asset} changed (embedded by {source}: {what}, which this test ran)"
                ));
            }
        }
        for (file, by) in &includers {
            if record.files.contains_key(*file) {
                continue; // what it ran there already decided
            }
            let said = &reshaped[file];
            if by.contains(record.test.file.as_str()) {
                reasons.push(format!("{said} (this test's file includes it)"));
            } else if let Some(by) = by.iter().find(|by| record.files.contains_key(**by)) {
                reasons.push(format!(
                    "{said} (included by {by}, which this test ran code in)"
                ));
            }
        }
        // A source added since the run, which no record names: it reaches
        // a test whose own file, or a file it ran code in, imports it now.
        for (file, importers) in &added.reached {
            if importers.contains(&record.test.file) {
                reasons.push(format!(
                    "{file} added since the run (this test's file loads it)"
                ));
            } else if let Some(importer) = importers
                .iter()
                .find(|importer| record.files.contains_key(*importer))
            {
                reasons.push(format!(
                    "{file} added since the run (imported by {importer}, which this test ran code in)"
                ));
            }
        }
        for (file, names) in &named_by_tests {
            if record.files.contains_key(*file) || *file == record.test.file.as_str() {
                continue; // what it ran there already decided
            }
            let source = test_sources
                .entry(record.test.file.as_str())
                .or_insert_with(|| fs::read_to_string(root.join(&record.test.file)).ok());
            if let Some(name) = source
                .as_deref()
                .and_then(|text| names.iter().find(|name| names_word(text, name)))
            {
                reasons.push(format!(
                    "{file}: declarations changed, and the test file names {name} (code that runs once per process is credited to the first test to reach it)"
                ));
            }
        }
        if !crate::coverage_report::coverage_is_complete(&record.attribution) {
            // What its own record proves is the strong claim, and it keeps it:
            // a Ruby test credited with the changed line ran the changed line,
            // whatever else it also ran unrecorded.
            let proven = !reasons.is_empty();
            // The run's bound is what stands in for a record this test does
            // not have. Where it has one that already proves the change
            // reached it, saying so twice says nothing twice.
            if !proven {
                reasons.extend(beyond_the_run.iter().cloned());
                reasons.sort();
                reasons.dedup();
            }
            let entry = json!({
                "file": record.test.file,
                "name": record.test.name,
                "reasons": reasons,
                "attribution": record.attribution,
            });
            if proven {
                affected.push(entry);
            } else if reasons.is_empty() {
                unaffected.push(entry);
            } else {
                undetermined.push(entry);
            }
            continue;
        }
        let entry = json!({"file":record.test.file,"name":record.test.name,"reasons":reasons,"changedCode":changed_code});
        if reasons.is_empty() {
            unaffected.push(entry);
        } else {
            affected.push(entry);
        }
    }
    // Most likely to fail first: a test whose own file or name shares words
    // with a changed file (`test_receivebuffer.py` for `_receivebuffer.py`).
    // Replaying real commits in nine projects, this put a failing test in the
    // first three for 20 of 57 breaking commits where file order managed 13
    // (25 with assertion verdicts breaking its ties).
    let changed_words = changes
        .iter()
        .filter(|(_, change)| !matches!(change, FileChange::Same | FileChange::CommentsOnly))
        .flat_map(|(file, _)| words_of(file))
        .collect::<BTreeSet<_>>();
    for bucket in [&mut affected, &mut undetermined] {
        for entry in bucket.iter_mut() {
            entry["nameMatch"] = json!(name_match(entry, &changed_words));
        }
        bucket.sort_by_key(|entry| std::cmp::Reverse(entry["nameMatch"].as_u64().unwrap_or(0)));
    }
    Ok(json!({
        "run": run.id,
        "affected": affected,
        // Kept apart from `affected` because they are a different claim. A
        // test is affected when a change reached code it is recorded as having
        // run; it is undetermined when nothing recorded what it ran and the
        // change is inside what the run as a whole covered. Merging them would
        // report a precision the run does not have -- but both have to be run,
        // so both are in `--names`.
        "undetermined": undetermined,
        "unaffected": unaffected,
        "changedFiles": files,
        // What the change reached of code the run covered: the bound of what
        // a test whose own record is incomplete could have reached.
        "beyondTheRun": beyond_the_run,
        // Changed code the run measured nothing of: what it reaches is not in
        // any test's record. Run what it can reach in full.
        "unmeasured": unmeasured,
        // Sources added since the run: those no file its tests ran or load
        // imports are of unknown reach. Run what they can reach in full.
        "newFiles": added.files,
        "summary": {
            "tests": executions.tests.len(),
            "affected": affected.len(),
            "undetermined": undetermined.len(),
            "unaffected": unaffected.len(),
            "changedFiles": files.len(),
        },
        "meaning": "Tests whose recorded execution a change since the run could have reached, and those whose execution nothing recorded: a test that ran alongside others has no coverage of its own, so it is undetermined whenever a change reaches anything the run covered. Run both. A file the run never captured, a dependency or a configuration change is not seen here; see workingTree."
    }))
}
/// Whether a Rust declaration is test code -- a `#[test]` function or one
/// inside a `#[cfg(test)]` module -- which no probe measures.
fn test_code(root: &Path, file: &str, path: &str) -> bool {
    let outline = fs::read_to_string(root.join(file))
        .ok()
        .and_then(|source| crate::rust_reads::outline(&source))
        .unwrap_or_default();
    // A module is no code of its own: what is inside one is.
    outline
        .test_modules
        .iter()
        .any(|module| path.starts_with(&format!("{module}::")))
        || outline
            .functions
            .iter()
            .any(|function| function.test && function.path == path)
}

/// The sources added since a run, and which of the files its tests ran or
/// are written in import each now.
#[derive(Default)]
struct Added {
    /// Each added source a file of the run's imports, with those files.
    reached: BTreeMap<String, BTreeSet<String>>,
    /// Every added source, with what reaches it: `importedBy`, or a reach
    /// that is `unknown, new file`.
    files: Vec<Value>,
}

/// The JavaScript and TypeScript sources the checkout has under the roots
/// the run measured and the run never recorded: added since. No record says
/// which test runs one, so the import graph does, as it stands now: a test
/// reaches an added file that its own file, or a file it ran code in,
/// imports, through other files or not. One that none of those import has a
/// reach no one can say.
fn added_sources(
    root: &Path,
    run: &StoredRun,
    manifest: &InputManifest,
    executions: &Executions,
) -> Added {
    if manifest.language != "javascript" {
        return Added::default();
    }
    let Ok(scope) =
        crate::source_discovery::discover_source_scope(root, run.metadata.source_roots.as_deref())
    else {
        return Added::default();
    };
    let added = scope
        .source_files
        .into_iter()
        .filter(|file| !manifest.files.contains_key(file))
        .collect::<BTreeSet<_>>();
    if added.is_empty() {
        return Added::default();
    }
    let imports = crate::test_loads::Imports::new(root);
    let importers = executions
        .tests
        .iter()
        .flat_map(|record| record.files.keys().chain([&record.test.file]))
        .collect::<BTreeSet<_>>();
    let mut reached = BTreeMap::<String, BTreeSet<String>>::new();
    importers
        .into_iter()
        .flat_map(|importer| {
            let loads = imports.loads([importer.as_str()]);
            loads
                .files
                .intersection(&added)
                .map(|file| (file.clone(), importer.clone()))
                .collect::<Vec<_>>()
        })
        .for_each(|(file, importer)| {
            reached.entry(file).or_default().insert(importer);
        });
    let files = added
        .iter()
        .map(|file| match reached.get(file) {
            Some(importers) => json!({"file": file, "importedBy": importers}),
            None => json!({"file": file, "reach": "unknown, new file"}),
        })
        .collect();
    Added { reached, files }
}

/// Why a test is affected by a change to its own file.
fn test_file_reasons(change: Option<&FileChange<'_>>, reasons: &mut Vec<String>) {
    match change {
        None | Some(FileChange::Same | FileChange::CommentsOnly | FileChange::Added) => {}
        Some(FileChange::Removed) => reasons.push("test file removed".to_owned()),
        Some(FileChange::Bytes) => reasons.push("test file changed".to_owned()),
        Some(FileChange::Code {
            before,
            after,
            diff,
            ..
        }) => reasons.push(format!(
            "test file changed: {}",
            describe(before, after, diff)
        )),
    }
}

/// A Rust source file's module path in its crate: `run::tests` for
/// `src/run/tests.rs`, empty for the crate root.
fn rust_module_path(file: &str) -> String {
    let inside = file.rsplit_once("src/").map_or(file, |(_, inside)| inside);
    let mut parts = inside
        .trim_end_matches(".rs")
        .split('/')
        .collect::<Vec<_>>();
    if matches!(parts.last(), Some(&"lib" | &"main" | &"mod")) {
        parts.pop();
    }
    parts.join("::")
}

/// A Rust test's name within its crate, for reading what it names: the
/// record's name without the file it begins with.
fn rust_test_name(record: &Execution) -> Option<&str> {
    record
        .test
        .file
        .ends_with(".rs")
        .then(|| {
            record
                .test
                .name
                .strip_prefix(record.test.file.as_str())
                .and_then(|name| name.strip_prefix("::"))
        })
        .flatten()
}

fn rust_key(record: &Execution) -> String {
    format!("{}::{}", record.test.file, record.test.name)
}

/// The changed files measured Rust source embeds with `include_str!`,
/// `include_bytes!` or `include!`, each with the file embedding it, the unit
/// of the run's view of that file the macro sits in, and that unit named.
fn embedded_files(
    root: &Path,
    manifest: &InputManifest,
    now: &FileManifest,
    rust: &mut BTreeMap<String, RustFile>,
    changes: &BTreeMap<&str, FileChange<'_>>,
    measured: impl Fn(&str) -> bool,
) -> BTreeMap<String, (String, usize, String)> {
    let changed = changes
        .iter()
        .filter(|(_, change)| {
            !matches!(
                change,
                FileChange::Same | FileChange::CommentsOnly | FileChange::Added
            )
        })
        .map(|(file, _)| *file)
        .collect::<Vec<_>>();
    let mut embedded = BTreeMap::new();
    if changed.is_empty() {
        return embedded;
    }
    for file in manifest
        .files
        .keys()
        .filter(|file| file.ends_with(".rs") && measured(file))
    {
        let input = RustFile::get(rust, root, file);
        let source = &input.source;
        if !source.contains("include") {
            continue;
        }
        // A file that does not parse embeds nothing Supercov can read.
        let outline = input.outline();
        let directory = Path::new(file).parent().unwrap_or(Path::new(""));
        // A path that climbs out of the checkout names nothing in it.
        let embeds = outline.embeds.iter().filter_map(|embed| {
            crate::test_loads::normal(&directory.join(&embed.path)).map(|path| (embed, path))
        });
        embeds.for_each(|(embed, path)| {
            let line = source[..embed.offset].matches('\n').count() + 1;
            let column = embed.offset - source[..embed.offset].rfind('\n').map_or(0, |n| n + 1) + 1;
            let now_unit = now
                .get(file)
                .and_then(|f| f.code.as_ref())
                .map(|code| code.units[code.unit_at(line, column)].path.clone());
            let before = manifest.files.get(file).and_then(|f| f.code.as_ref());
            let unit = before
                .zip(now_unit)
                .and_then(|(code, path)| code.units.iter().position(|u| u.path == path))
                .unwrap_or(0);
            let what = before
                .map(|code| code.units[unit].describe())
                .unwrap_or_default();
            let prefix = format!("{}/", path.trim_end_matches('/'));
            changed
                .iter()
                .filter(|asset| embed.prefix && asset.starts_with(&prefix) || **asset == path)
                .for_each(|asset| {
                    embedded
                        .entry((*asset).to_owned())
                        .or_insert_with(|| (file.clone(), unit, what.clone()));
                });
        });
    }
    embedded
}

/// For each changed JVM, C# or Swift file whose declarations changed, the names a
/// test file may use to reach it: its top-level classes and its own name.
fn named_by_tests<'a>(
    changes: &BTreeMap<&'a str, FileChange<'_>>,
) -> BTreeMap<&'a str, BTreeSet<String>> {
    changes
        .iter()
        .filter(|(file, _)| {
            [".java", ".kt", ".kts", ".groovy", ".scala", ".cs", ".swift"]
                .iter()
                .any(|extension| file.ends_with(extension))
        })
        .filter_map(|(file, change)| match change {
            FileChange::Code {
                before,
                narrow: false,
                ..
            } => {
                let stem = file
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let mut names = before
                    .units
                    .iter()
                    .filter(|unit| unit.parent.is_none_or(|p| before.units[p].path.is_empty()))
                    .filter_map(|unit| unit.path.rsplit('.').next())
                    // A class of C# is named with what it is generic in.
                    .filter_map(|name| name.split('<').next().map(str::to_owned))
                    .filter(|name| name.len() > 2)
                    .collect::<BTreeSet<_>>();
                if stem.len() > 2
                    && !matches!(stem.as_str(), "mod" | "lib" | "main" | "index" | "__init__")
                {
                    names.insert(stem);
                }
                Some((*file, names))
            }
            _ => None,
        })
        .collect::<BTreeMap<_, _>>()
}

/// The words a file's name is made of, test markers aside:
/// `tests/test_receive_buffer.py` -> `receive`, `buffer`;
/// `ReceiveBufferTest.java` -> `receive`, `buffer`.
fn words_of(path: &str) -> BTreeSet<String> {
    let stem = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = stem.split('.').next().unwrap_or(stem);
    split_words(stem)
        .into_iter()
        .filter(|w| !matches!(w.as_str(), "test" | "tests" | "spec" | "specs"))
        .collect()
}

/// `receiveBuffer_v2` -> `receive`, `buffer`, `v2`: camel and snake case
/// split, lowercased, single letters dropped.
fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        // A lowercase letter or digit before is in `current`.
        if c.is_uppercase() && previous_lower {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words.into_iter().filter(|w| w.len() > 1).collect()
}

/// How many of the changed files' words a test's file or name shares.
fn name_match(entry: &Value, changed: &BTreeSet<String>) -> usize {
    let file = entry["file"].as_str().unwrap_or("");
    let name = entry["name"].as_str().unwrap_or("");
    // The test's own name: after the last separator a runner puts between a
    // file or class and the test (`::`, `#`, `>`, `.`), parameters aside.
    let own = name
        .rsplit(['#', ':', '>', '.', '/'])
        .next()
        .unwrap_or(name)
        .split(['[', '('])
        .next()
        .unwrap_or("");
    let mut words = words_of(file);
    words.extend(split_words(own));
    words.intersection(changed).count()
}

/// Whether `text` holds `word` as a whole identifier.
pub(crate) fn names_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().last();
        let after = text[at + word.len()..].chars().next();
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !part(before) && !part(after)
    })
}

/// A declaration's own lines: its span without the spans of the
/// declarations nested in it, as inclusive `[first, last]` ranges.
fn own_lines(code: &crate::source_units::Code, index: usize) -> Vec<[usize; 2]> {
    let unit = &code.units[index];
    let mut children = code
        .units
        .iter()
        .filter(|u| u.parent == Some(index))
        .map(|u| (u.line, u.end_line))
        .collect::<Vec<_>>();
    children.sort_unstable();
    let mut out = Vec::new();
    let mut next = unit.line;
    for (start, end) in children {
        if start > next {
            out.push([next, start - 1]);
        }
        next = next.max(end + 1);
    }
    if next <= unit.end_line {
        out.push([next, unit.end_line]);
    }
    out
}

pub fn coverage(run: &StoredRun) -> Result<CoverageReport, String> {
    analyze_coverage_archive(&ArchiveReportRequest {
        archive_path: run.evidence_path.clone(),
        run_id: run.evidence_run_id().to_owned(),
        generated_at: run.metadata.started_at.clone(),
        integrity: None,
        test_exit_code: ExitCodeInput::Present(run.metadata.test_exit_code),
        test_filter: None,
    })
    .map_err(|e| format!("{e:?}"))
}
#[cfg(test)]
fn byte_column(source: &str, line: usize, column: usize, language: &str) -> Option<usize> {
    byte_column_in(source, &line_starts(source), line, column, language)
}

/// `byte_column`, given where each line starts, so that resolving a whole
/// file's statements looks each line up instead of walking the file to it.
fn byte_column_in(
    source: &str,
    starts: &[usize],
    line: usize,
    column: usize,
    language: &str,
) -> Option<usize> {
    if line == 0 {
        return None;
    }
    let line = line_text(source, starts, line)?;
    if language != "javascript" {
        // Native Rust, Python and Ruby manifests use zero-based byte columns.
        return column.checked_add(1);
    }
    if column == 0 {
        return None;
    }
    let mut units = 0;
    for (byte, ch) in line.char_indices() {
        if units == column - 1 {
            return Some(byte + 1);
        }
        units += ch.len_utf16();
    }
    (units == column - 1).then_some(line.len() + 1)
}

#[cfg(test)]
mod tests {
    /// A run's archived statement exclusions read from its entries as from
    /// its archive: a list, none where there is no entry, and the error that
    /// reading back a list that is not one gives.
    #[test]
    fn archived_statement_exclusions_read_as_the_archive_does() {
        let entry = |contents: &str| crate::evidence_archive::EvidenceArchiveEntry {
            path: "statement-exclusions.json".into(),
            contents: contents.as_bytes().to_vec(),
        };
        assert_eq!(
            super::archived_statement_exclusions(&[entry(r#"[{"file":"a.js"}]"#)]),
            Ok(vec![serde_json::json!({"file": "a.js"})])
        );
        assert_eq!(super::archived_statement_exclusions(&[]), Ok(Vec::new()));
        assert!(super::archived_statement_exclusions(&[entry(r#"{"file":"a.js"}"#)]).is_err());
    }

    /// On an empty line of JavaScript the first column is the line's end,
    /// and no other column is on it.
    /// A file whose bytes are what the last run read is not parsed again;
    /// one that changed is, and so is every file where what was kept is
    /// damaged or another Supercov's.
    #[test]
    fn a_file_is_parsed_once_for_every_run_that_reads_the_same_bytes() {
        let root = crate::test_directory::TestDirectory::adopt(std::env::temp_dir().join(format!(
            "supercov-kept-units-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        fs::create_dir_all(&*root).unwrap();
        let kept = root.join(".supercov/cache/source-units-go");
        let inputs = |b: &str| Inputs {
            language: "go".into(),
            files: [
                ("a.go", "package p\n\nfunc A() {}\n"),
                ("b.go", b),
                ("broken.go", "func {"),
            ]
            .map(|(file, text)| (file.to_owned(), text.to_owned()))
            .into(),
        };
        let first = inputs("package p\n\nfunc B() {}\n");
        assert_eq!(first.manifest_kept(&root), first.manifest());
        // What is kept is what is answered, for the same bytes alone.
        let mut marked = first.manifest().files;
        ["a.go", "b.go"].iter().for_each(|file| {
            marked
                .get_mut(*file)
                .unwrap()
                .code
                .as_mut()
                .unwrap()
                .semantic = "kept".into();
        });
        let keep = |build: &str| {
            let files = serde_json::to_vec(&marked).unwrap();
            crate::rust_build_cache::write_checked(
                &root,
                &kept,
                &[build.as_bytes(), &files].concat(),
            );
        };
        keep(ENGINE_BUILD);
        assert_eq!(first.manifest_kept(&root).files, marked);
        let edited = inputs("package p\n\nfunc B() { println() }\n");
        let now = edited.manifest_kept(&root);
        assert_eq!(now.files["a.go"], marked["a.go"]);
        assert_eq!(now.files["b.go"], edited.manifest().files["b.go"]);
        assert_eq!(edited.manifest_kept(&root), now);
        keep(&"0".repeat(ENGINE_BUILD.len()));
        assert_eq!(first.manifest_kept(&root), first.manifest());
        fs::write(&kept, "damaged").unwrap();
        assert_eq!(first.manifest_kept(&root), first.manifest());
    }

    #[test]
    fn an_empty_line_has_its_first_column_only() {
        assert_eq!(super::byte_column("a\n\nb\n", 2, 1, "javascript"), Some(1));
        assert_eq!(super::byte_column("a\n\nb\n", 2, 2, "javascript"), None);
    }

    /// An execution recorded before attribution was a question is exact.
    #[test]
    fn an_execution_that_says_nothing_of_attribution_is_exact() {
        let execution = serde_json::from_str::<Execution>(
            r#"{"test":{"file":"t.js","name":"n"},"passed":true,"files":{}}"#,
        )
        .unwrap();
        assert_eq!(
            execution.attribution,
            crate::coverage_report::ATTRIBUTION_EXACT
        );
    }

    #[test]
    fn a_shard_is_a_number_and_anything_else_is_an_entrys_own_name() {
        assert_eq!(
            unsharded("shards/1/shards/2/manifest.json"),
            "manifest.json"
        );
        assert_eq!(unsharded("shards//manifest.json"), "shards//manifest.json");
        assert_eq!(
            unsharded("shards/a1/manifest.json"),
            "shards/a1/manifest.json"
        );
        assert_eq!(unsharded("manifest.json"), "manifest.json");
    }

    use super::*;

    /// Line zero and a line past the end hold no text; the last line is
    /// read to the end, and a carriage return before a line feed is not text.
    #[test]
    fn a_line_is_read_as_lines_reads_it() {
        let source = "a\r\nb";
        let starts = line_starts(source);
        assert_eq!(line_text(source, &starts, 0), None);
        assert_eq!(line_text(source, &starts, 1), Some("a"));
        assert_eq!(line_text(source, &starts, 2), Some("b"));
        assert_eq!(line_text(source, &starts, 3), None);
        assert_eq!(line_text("a\n", &line_starts("a\n"), 2), None);
    }
    use crate::evidence_archive::{read_archive, write_archive};
    use crate::run_store::discover_runs;

    fn prepare_publication(
        root: &Path,
        directory: &Path,
        metadata: &RunMetadata,
    ) -> Result<(), String> {
        prepare_publication_with(root, directory, metadata, None, None)
    }

    fn recorded(run: &StoredRun) -> Executions {
        executions_of(run).expect("a record")
    }

    #[test]
    fn a_merged_run_has_the_manifest_its_parents_share() {
        // `shards/<n>/` is where a merge puts each parent's entries; a parent
        // that was merged itself brings its own level.
        assert_eq!(unsharded("source-inputs.json"), "source-inputs.json");
        assert_eq!(
            unsharded("shards/0/source-inputs.json"),
            "source-inputs.json"
        );
        assert_eq!(
            unsharded("shards/12/shards/1/source-inputs.json"),
            "source-inputs.json"
        );
        assert_eq!(
            unsharded("shards/x/source-inputs.json"),
            "shards/x/source-inputs.json"
        );
        assert_eq!(
            unsharded("shards/source-inputs.json"),
            "shards/source-inputs.json"
        );

        let entry = |path: &str, contents: &str| crate::evidence_archive::EvidenceArchiveEntry {
            path: path.into(),
            contents: contents.as_bytes().to_vec(),
        };
        let named = |path: &str| unsharded(path) == ARCHIVE_PATH;
        // The same manifest three times, once spelled differently, is one.
        let same = [
            entry("shards/0/source-inputs.json", r#"{"files":{"a.js":1}}"#),
            entry("shards/1/source-inputs.json", r#"{"files":{"a.js":1}}"#),
            entry("shards/2/source-inputs.json", r#"{ "files": {"a.js": 1} }"#),
            entry("shards/0/tests.jsonl", "not read"),
        ];
        assert_eq!(
            the_one(&same, named).unwrap(),
            Some(json!({"files": {"a.js": 1}}))
        );
        // Two different ones are refused: the merged run is not one run's code.
        let different = [
            entry("shards/0/source-inputs.json", r#"{"files":{"a.js":1}}"#),
            entry("shards/1/source-inputs.json", r#"{"files":{"a.js":2}}"#),
        ];
        assert!(
            the_one(&different, named)
                .unwrap_err()
                .contains("different source manifests")
        );
        assert_eq!(the_one(&[], named).unwrap(), None);
        // One that is no JSON is refused, first or after another.
        for broken in [
            vec![entry("shards/0/source-inputs.json", "{")],
            vec![
                entry("shards/0/source-inputs.json", r#"{"files":{}}"#),
                entry("shards/1/source-inputs.json", "{"),
            ],
        ] {
            assert!(the_one(&broken, named).is_err());
        }
    }

    /// `byte_column` as it was before it took line starts.
    fn reference_byte_column(
        source: &str,
        line: usize,
        column: usize,
        language: &str,
    ) -> Option<usize> {
        if line == 0 {
            return None;
        }
        let line = source.lines().nth(line - 1)?;
        if language != "javascript" {
            return column.checked_add(1);
        }
        if column == 0 {
            return None;
        }
        let mut units = 0;
        for (byte, ch) in line.char_indices() {
            if units == column - 1 {
                return Some(byte + 1);
            }
            units += ch.len_utf16();
        }
        (units == column - 1).then_some(line.len() + 1)
    }

    #[test]
    fn a_column_from_line_starts_agrees_with_walking_the_file() {
        // JavaScript columns count UTF-16 units, so text whose widths differ --
        // accents, and an emoji that is two units -- is where they could part.
        for source in [
            "",
            "a",
            "a\n",
            "a\r\nb\r\n",
            "x\r",
            "héllo\nwörld\n",
            "😀x\ny😀z\n",
            "const a = 1;\n  b();\n",
        ] {
            let starts = line_starts(source);
            for language in ["javascript", "python"] {
                for line in 0..source.len() + 3 {
                    for column in 0..source.len() + 4 {
                        assert_eq!(
                            byte_column_in(source, &starts, line, column, language),
                            reference_byte_column(source, line, column, language),
                            "{language} {line}:{column} in {source:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn publication_records_what_each_test_ran_and_affected_tests_reads_it() {
        let root = std::env::temp_dir().join(format!("supercov-affected-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        // The fixture's one point sits at line 1, column 0, so `work` has to
        // start the file: an `export` keyword there would belong to the top
        // level, not to the function.
        let app = "function work() {\n  return 1;\n}\nfunction idle() {\n  return 2;\n}\n";
        let test = "import assert from 'node:assert/strict';\nimport { LIMIT } from '../src/config.js';\nassert.equal(work(), 1);\n";
        let config = "export const LIMIT = 5;\nfunction check(n) {\n  return n < LIMIT;\n}\n";
        fs::write(root.join("src/app.js"), app).unwrap();
        fs::write(root.join("src/config.js"), config).unwrap();
        fs::write(root.join("tests/app.test.js"), test).unwrap();
        // The fixture run's one point sits at line 1, column 0 of src/app.js
        // with a zero-based byte column, which is how every non-JavaScript
        // frontend reports; the language is named for that.
        let inputs = crate::source_capture::capture(
            &root,
            "python",
            [
                "src/app.js".into(),
                "src/config.js".into(),
                "tests/app.test.js".into(),
            ],
        )
        .unwrap();
        let directory = crate::run_store::create_analyzable_test_run(&root, "first");
        let path = directory.join("evidence.raw.gz");
        let entries = crate::source_capture::append(read_archive(&path).unwrap(), &inputs);
        let archive = write_archive(entries, &path).unwrap();
        let metadata_path = directory.join("run.json");
        let mut metadata: RunMetadata =
            serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
        metadata.raw_evidence.files = archive.files;
        metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
        metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
        fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        prepare_publication(&root, &directory, &metadata).unwrap();
        let run = discover_runs(&root).unwrap().runs.remove(0);
        let stored = load_manifest(&run).unwrap();
        let executions = &recorded(&run);
        let code = stored.manifest.files["src/app.js"].code.as_ref().unwrap();
        let work = code.units.iter().position(|u| u.path == "work").unwrap();
        let idle = code.units.iter().position(|u| u.path == "idle").unwrap();
        assert_eq!(executions.tests.len(), 1);
        let record = &executions.tests[0];
        assert_eq!(record.test.file, "tests/app.test.js");
        assert_eq!(record.test.name, "test");
        assert!(record.passed);
        assert_eq!(record.files["src/app.js"], vec![work]);
        assert_eq!(
            executions.probed["src/app.js"],
            vec![work],
            "idle holds no probe in this run"
        );
        let _ = idle;

        let names = |value: &Value, key: &str| {
            value[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        // Nothing changed.
        let report = affected_tests(&root, &run).unwrap();
        assert!(names(&report, "affected").is_empty(), "{report}");
        assert_eq!(names(&report, "unaffected"), ["test"]);
        assert_eq!(report["summary"]["changedFiles"], 0);
        // A comment: still nothing.
        fs::write(root.join("src/app.js"), format!("// about\n{app}")).unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert!(names(&report, "affected").is_empty(), "{report}");
        assert_eq!(report["changedFiles"][0]["change"], "formatting");
        // A body the test ran: affected, and it says which.
        fs::write(
            root.join("src/app.js"),
            app.replace("return 1;", "return 1 + 0;"),
        )
        .unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(names(&report, "affected"), ["test"]);
        assert_eq!(
            report["affected"][0]["reasons"][0],
            "src/app.js: work (line 1) changed (this test ran it)"
        );
        // A body the test did not run, once idle has a probe of its own: not
        // affected. Here idle holds none, so the change is not one that can
        // be said to have missed the test, and it counts.
        fs::write(
            root.join("src/app.js"),
            app.replace("return 2;", "return 2 + 0;"),
        )
        .unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(names(&report, "affected"), ["test"], "{report}");
        assert!(
            report["affected"][0]["reasons"][0]
                .as_str()
                .unwrap()
                .contains("this test ran code in this file"),
            "{report}"
        );
        // A function added and nothing else: not affected, as code written
        // before it cannot have run it; the file still lists as changed.
        fs::write(
            root.join("src/app.js"),
            format!("{app}function more() {{}}\n"),
        )
        .unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert!(names(&report, "affected").is_empty(), "{report}");
        assert_eq!(report["changedFiles"][0]["change"], "declarations");
        // A declaration added with the top level changed: affected, the
        // file's shape changed.
        fs::write(root.join("src/app.js"), format!("{app}const more = 1;\n")).unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(names(&report, "affected"), ["test"], "{report}");
        // The test file itself.
        fs::write(root.join("src/app.js"), app).unwrap();
        fs::write(root.join("tests/app.test.js"), test.replace("1)", "2)")).unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(names(&report, "affected"), ["test"]);
        assert!(
            report["affected"][0]["reasons"][0]
                .as_str()
                .unwrap()
                .starts_with("test file changed"),
            "{report}"
        );
        // Top-level code in a file the test names but never ran a statement
        // of: outside the JVM, not affected (a JVM class's static initializer
        // is the case the naming rule is for).
        fs::write(root.join("tests/app.test.js"), test).unwrap();
        fs::write(root.join("src/config.js"), config.replace("= 5", "= 6")).unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert!(names(&report, "affected").is_empty(), "{report}");
        fs::write(root.join("src/config.js"), config).unwrap();
        // A source file removed.
        fs::remove_file(root.join("src/app.js")).unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(
            report["affected"][0]["reasons"][0],
            "src/app.js removed (this test ran code in it)"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// What moved between two readings of a file, by name: changed, added
    /// and removed units each where there are some, and `declarations` when
    /// no unit did.
    #[test]
    fn a_change_is_described_by_the_units_that_moved() {
        let read = |source: &str| crate::source_units::code("a.js", source).unwrap();
        let describe_between = |before: &str, after: &str| {
            let (before, after) = (read(before), read(after));
            let diff = before.diff(&after);
            describe(&before, &after, &diff)
        };
        let base = "function a() {\n  return 1;\n}\nfunction b() {\n  return 2;\n}\n";
        assert_eq!(
            describe_between(
                base,
                &base.replace("function b() {\n  return 2;", "function c() {\n  return 3;")
            ),
            "added c (line 4); removed b (line 4)"
        );
        assert_eq!(
            describe_between(base, &base.replace("return 1;", "return 9;")),
            "a (line 1)"
        );
        assert_eq!(describe_between(base, base), "declarations");
    }

    /// h11's `test_receivebuffer.py` for `_receivebuffer.py`, commons-cli's
    /// `ConverterTests#testClassDoesNotInitialize` for `Converter.java`.
    #[test]
    fn a_test_named_like_the_changed_file_comes_first() {
        assert_eq!(
            words_of("h11/tests/test_receive_buffer.py"),
            BTreeSet::from(["receive".to_owned(), "buffer".to_owned()])
        );
        assert_eq!(
            words_of("src/test/java/org/apache/commons/cli/ConverterTests.java"),
            BTreeSet::from(["converter".to_owned()])
        );
        assert_eq!(
            split_words("parseHTTPVersion_v2"),
            ["parse", "httpversion", "v2"]
        );
        let changed = words_of("src/main/java/org/apache/commons/cli/Converter.java");
        let entry = |file: &str, name: &str| json!({"file": file, "name": name});
        assert_eq!(
            name_match(
                &entry(
                    "src/test/java/x/ConverterTests.java",
                    "x.ConverterTests#testClass()"
                ),
                &changed
            ),
            1
        );
        assert_eq!(
            name_match(
                &entry(
                    "src/test/java/x/OptionTests.java",
                    "x.OptionTests#testConverter()"
                ),
                &changed
            ),
            1,
            "the test's own name counts too"
        );
        assert_eq!(
            name_match(
                &entry(
                    "src/test/java/x/OptionTests.java",
                    "x.OptionTests#testBuilder()"
                ),
                &changed
            ),
            0
        );
    }

    /// apache/commons-cli's `Converter.CLASS`: a static field set in a
    /// static initializer credited to whichever test loaded the class first.
    /// Its tests are reached by the class's name; a JavaScript module's top
    /// level is not.
    #[test]
    fn a_jvm_class_changed_in_its_declarations_is_reached_by_its_name() {
        let java = "package app;\nclass Converter {\n    static final Object CLASS = null;\n    static int size(int n) {\n        return n;\n    }\n}\n";
        let before = FileFingerprint::read("src/app/Converter.java", java);
        let after = FileFingerprint::read(
            "src/app/Converter.java",
            &java.replace("CLASS = null", "CLASS = new Object()"),
        );
        let js = "export const LIMIT = 5;\n";
        let js_before = FileFingerprint::read("src/config.js", js);
        let js_after = FileFingerprint::read("src/config.js", &js.replace('5', "6"));
        let csharp = "class Price<T> { static int of = 5; class Row<U> { } }\n";
        let csharp_before = FileFingerprint::read("src/Prices.cs", csharp);
        let csharp_after = FileFingerprint::read("src/Prices.cs", &csharp.replace('5', "6"));
        let swift = "enum Price<T> { static let of = 5 }\nlet limit = 5\n";
        let swift_before = FileFingerprint::read("Sources/Shop/Rows.swift", swift);
        let swift_after =
            FileFingerprint::read("Sources/Shop/Rows.swift", &swift.replace('5', "6"));
        let changes = BTreeMap::from([
            (
                "Sources/Shop/Rows.swift",
                file_change(Some(&swift_before), Some(&swift_after), Some(&[])).unwrap(),
            ),
            (
                "src/Prices.cs",
                file_change(Some(&csharp_before), Some(&csharp_after), Some(&[])).unwrap(),
            ),
            (
                "src/app/Converter.java",
                file_change(Some(&before), Some(&after), Some(&[])).unwrap(),
            ),
            (
                "src/config.js",
                file_change(Some(&js_before), Some(&js_after), Some(&[])).unwrap(),
            ),
            // A class that did not exist names nothing a test could have read.
            (
                "src/app/Fresh.java",
                file_change(None, Some(&after), Some(&[])).unwrap(),
            ),
        ]);
        let named = named_by_tests(&changes);
        assert_eq!(
            named.get("src/app/Converter.java"),
            Some(&BTreeSet::from(["Converter".to_owned()]))
        );
        assert_eq!(
            named.get("src/Prices.cs"),
            Some(&BTreeSet::from(["Price".to_owned(), "Prices".to_owned()]))
        );
        assert_eq!(
            named.get("Sources/Shop/Rows.swift"),
            Some(&BTreeSet::from(["Price".to_owned(), "Rows".to_owned()]))
        );
        assert!(!named.contains_key("src/config.js"));
        assert!(!named.contains_key("src/app/Fresh.java"));
        assert!(names_word("assertEquals(Converter.CLASS, x)", "Converter"));
        assert!(!names_word("ConverterTests", "Converter"));
    }

    #[test]
    fn a_test_that_ran_beside_others_is_undetermined_rather_than_unaffected() {
        // A parallel suite's coverage sits in the record nobody could claim,
        // and the tests beside it hold nothing of their own. Reading "this
        // test's record does not mention the changed file" as "this test is
        // unaffected" would answer `0 of 1 tests affected` for a change to the
        // only code the run executed -- and an agent running only the affected
        // tests would run nothing. The run's own bound is what stands in.
        let root = std::env::temp_dir().join(format!(
            "supercov-undetermined-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        let app = "function work() {\n  return 1;\n}\nfunction idle() {\n  return 2;\n}\n";
        let test = "import assert from 'node:assert/strict';\nimport { LIMIT } from '../src/config.js';\nassert.equal(work(), 1);\n";
        let config = "export const LIMIT = 5;\nfunction check(n) {\n  return n < LIMIT;\n}\n";
        fs::write(root.join("src/app.js"), app).unwrap();
        fs::write(root.join("src/config.js"), config).unwrap();
        fs::write(root.join("tests/app.test.js"), test).unwrap();
        let inputs = crate::source_capture::capture(
            &root,
            "python",
            ["src/app.js".into(), "tests/app.test.js".into()],
        )
        .unwrap();
        let directory = crate::run_store::create_run_wide_test_run(&root, "parallel");
        let path = directory.join("evidence.raw.gz");
        let entries = crate::source_capture::append(read_archive(&path).unwrap(), &inputs);
        let archive = write_archive(entries, &path).unwrap();
        let metadata_path = directory.join("run.json");
        let mut metadata: RunMetadata =
            serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
        metadata.raw_evidence.files = archive.files;
        metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
        metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
        fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        prepare_publication(&root, &directory, &metadata).unwrap();
        let run = discover_runs(&root).unwrap().runs.remove(0);

        let executions = &recorded(&run);
        assert_eq!(executions.tests.len(), 1, "the named test, not the record");
        let record = &executions.tests[0];
        assert_eq!(
            record.attribution,
            crate::coverage_report::ATTRIBUTION_RUN_WIDE
        );
        assert!(
            record.files.is_empty(),
            "it is credited with nothing: {:?}",
            record.files
        );
        assert!(
            !executions.covered["src/app.js"].is_empty(),
            "and the run is credited with what it reached"
        );

        let bucket = |value: &Value, key: &str| {
            value[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };

        // Nothing changed: nothing to rerun, and the run's bound says nothing
        // either.
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(bucket(&report, "unaffected"), ["test"], "{report}");
        assert!(bucket(&report, "undetermined").is_empty(), "{report}");

        // The one function the run executed changed. The test's own record
        // cannot say whether it reached it, and the run's can.
        fs::write(
            root.join("src/app.js"),
            app.replace("return 1;", "return 3;"),
        )
        .unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert!(
            bucket(&report, "affected").is_empty(),
            "nothing proves it ran the change: {report}"
        );
        assert_eq!(
            bucket(&report, "undetermined"),
            ["test"],
            "the run reached it, so this test might have: {report}"
        );
        assert_eq!(
            report["undetermined"][0]["attribution"],
            crate::coverage_report::ATTRIBUTION_RUN_WIDE,
            "{report}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_lower_bound_still_proves_what_it_recorded() {
        // Ruby's is the other incomplete attribution: the test is credited
        // with coverage, and that coverage is a floor rather than the whole of
        // what it ran. The floor is still evidence -- a test credited with the
        // changed line ran the changed line -- so it is affected outright,
        // with its own reason, rather than swept into the bucket for tests
        // nothing can say anything about.
        let root = std::env::temp_dir().join(format!(
            "supercov-partial-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        let app = "function work() {\n  return 1;\n}\nfunction idle() {\n  return 2;\n}\n";
        let test = "import assert from 'node:assert/strict';\nimport { LIMIT } from '../src/config.js';\nassert.equal(work(), 1);\n";
        let config = "export const LIMIT = 5;\nfunction check(n) {\n  return n < LIMIT;\n}\n";
        fs::write(root.join("src/app.js"), app).unwrap();
        fs::write(root.join("src/config.js"), config).unwrap();
        fs::write(root.join("tests/app.test.js"), test).unwrap();
        let inputs = crate::source_capture::capture(
            &root,
            "python",
            ["src/app.js".into(), "tests/app.test.js".into()],
        )
        .unwrap();
        let directory = crate::run_store::create_partial_test_run(&root, "partial");
        let path = directory.join("evidence.raw.gz");
        let entries = crate::source_capture::append(read_archive(&path).unwrap(), &inputs);
        let archive = write_archive(entries, &path).unwrap();
        let metadata_path = directory.join("run.json");
        let mut metadata: RunMetadata =
            serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
        metadata.raw_evidence.files = archive.files;
        metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
        metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
        fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        prepare_publication(&root, &directory, &metadata).unwrap();
        let run = discover_runs(&root).unwrap().runs.remove(0);

        let executions = recorded(&run);
        let record = &executions.tests[0];
        assert_eq!(
            record.attribution,
            crate::coverage_report::ATTRIBUTION_PARTIAL
        );
        assert!(
            !record.files.is_empty(),
            "a lower bound is coverage it was credited with"
        );

        let names = |value: &Value, key: &str| {
            value[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        fs::write(
            root.join("src/app.js"),
            app.replace("return 1;", "return 3;"),
        )
        .unwrap();
        let report = affected_tests(&root, &run).unwrap();
        assert_eq!(
            names(&report, "affected"),
            ["test"],
            "what its own record proves, it proves: {report}"
        );
        assert!(names(&report, "undetermined").is_empty(), "{report}");
        // And the reason is its own, not the run's stand-in.
        let reasons = report["affected"][0]["reasons"].as_array().unwrap();
        assert_eq!(reasons.len(), 1, "{report}");
        let reason = reasons[0].as_str().unwrap();
        assert!(
            reason.contains("this test ran it"),
            "the reason is its own: {report}"
        );
        assert!(
            !reason.contains("the run covered"),
            "and not the run's stand-in: {report}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_manifest_names_local_paths_with_full_hashes() {
        assert!(local_path("src/a.ts"));
        for bad in ["", "a\\b", "C:/a", "a//b", "./a", "a/../b", "a/."] {
            assert!(!local_path(bad), "{bad:?}");
        }
        let manifest = |path: &str, sha256: &str| InputManifest {
            schema_version: MANIFEST_SCHEMA,
            language: "javascript".into(),
            files: [(
                path.to_owned(),
                FileFingerprint {
                    sha256: sha256.into(),
                    bytes: 1,
                    code: None,
                },
            )]
            .into_iter()
            .collect(),
        };
        let good = "a".repeat(64);
        validate_manifest(&manifest("src/a.ts", &good)).unwrap();
        for (path, sha256) in [
            ("../a.ts", good.as_str()),
            ("src/a.ts", "abc"),
            ("src/a.ts", &"z".repeat(64)),
        ] {
            assert!(
                validate_manifest(&manifest(path, sha256)).is_err(),
                "{path} {sha256}"
            );
        }
    }

    /// Names split the way identifiers read, and a declaration's own lines
    /// are its span less its children's.
    #[test]
    fn words_names_and_own_lines_read_the_way_code_does() {
        assert_eq!(split_words("receiveBuffer_v2"), ["receive", "buffer", "v2"]);
        assert_eq!(split_words("HTTPServer"), ["httpserver"]);
        assert_eq!(split_words("aB"), Vec::<String>::new());
        assert_eq!(split_words("__x__yz"), ["yz"]);
        let words = |path: &str| words_of(path).into_iter().collect::<Vec<_>>();
        assert_eq!(words("tests/test_receive_buffer.py"), ["buffer", "receive"]);
        assert_eq!(words("ReceiveBufferTest.java"), ["buffer", "receive"]);
        assert_eq!(words("C:\\app\\spec_io.rb"), ["io"]);
        assert!(names_word("let total_x = total;", "total"));
        assert!(names_word("(total)", "total"));
        assert!(!names_word("subtotal + total_x", "total"));
        assert!(!names_word("", "total"));
        let changed = ["buffer", "receive", "send"]
            .map(str::to_owned)
            .into_iter()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            name_match(
                &serde_json::json!({"file": "tests/test_buffer.py", "name": "tests/test_buffer.py::test_receive[1]"}),
                &changed
            ),
            2
        );
        assert_eq!(
            name_match(&serde_json::json!({"name": "Suite > sends(x)"}), &changed),
            0
        );
        assert_eq!(name_match(&serde_json::json!({}), &changed), 0);
        let own = |source: &str, path: &str| {
            let code = crate::source_units::code("src/a.rs", source).unwrap();
            let index = code
                .units
                .iter()
                .position(|unit| unit.path == path)
                .unwrap();
            own_lines(&code, index)
        };
        // Adjacent children leave the first and last lines.
        assert_eq!(
            own("mod m {\n    fn a() {}\n    fn b() {}\n}\n", "m"),
            [[1, 1], [4, 4]]
        );
        // A gap between children is the declaration's own.
        assert_eq!(
            own("mod m {\n    fn a() {}\n\n    fn b() {}\n}\n", "m"),
            [[1, 1], [3, 3], [5, 5]]
        );
        // A child that fills the declaration leaves it nothing.
        assert_eq!(own("mod m { fn a() {} }\n", "m"), Vec::<[usize; 2]>::new());
        assert_eq!(own("fn a() {\n}\n", "a"), [[1, 2]]);
    }

    use std::path::PathBuf;

    /// A project with the fixture run's source, and one of its runs per id,
    /// made by `make` and published with `files` as its source manifest.
    struct Project {
        /// Holds the project, and room beside it.
        base: crate::test_directory::TestDirectory,
        root: PathBuf,
    }

    const APP: &str = "function work() {\n  return 1;\n}\nfunction idle() {\n  return 2;\n}\n";

    impl Project {
        fn new(label: &str) -> Self {
            let base = std::env::temp_dir().join(format!(
                "supercov-manifest-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let root = base.join("project");
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("tests")).unwrap();
            fs::write(root.join("src/app.js"), APP).unwrap();
            fs::write(
                root.join("tests/app.test.js"),
                "import assert from 'node:assert/strict';\nassert.equal(work(), 1);\n",
            )
            .unwrap();
            Self {
                base: crate::test_directory::TestDirectory::adopt(base),
                root,
            }
        }

        fn write(&self, file: &str, text: &str) {
            fs::write(self.root.join(file), text).unwrap();
        }

        /// The run's directory, its archive holding `added` beside the rest.
        fn run_with(
            &self,
            id: &str,
            make: fn(&Path, &str) -> PathBuf,
            added: Vec<crate::evidence_archive::EvidenceArchiveEntry>,
        ) -> PathBuf {
            let directory = make(&self.root, id);
            let path = directory.join("evidence.raw.gz");
            let mut entries = read_archive(&path).unwrap();
            entries.extend(added);
            let archive = write_archive(entries, &path).unwrap();
            let metadata_path = directory.join("run.json");
            let mut metadata: RunMetadata =
                serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
            metadata.raw_evidence.files = archive.files;
            metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
            metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
            fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
            directory
        }

        fn stored(&self, id: &str) -> StoredRun {
            discover_runs(&self.root)
                .unwrap()
                .runs
                .into_iter()
                .find(|run| run.id == id)
                .unwrap()
        }

        fn published(
            &self,
            id: &str,
            make: fn(&Path, &str) -> PathBuf,
            files: &[&str],
        ) -> StoredRun {
            self.published_with(id, make, files, Vec::new())
        }

        fn published_with(
            &self,
            id: &str,
            make: fn(&Path, &str) -> PathBuf,
            files: &[&str],
            mut added: Vec<crate::evidence_archive::EvidenceArchiveEntry>,
        ) -> StoredRun {
            let inputs = crate::source_capture::capture(
                &self.root,
                "python",
                files.iter().map(PathBuf::from),
            )
            .unwrap();
            let entry = crate::evidence_archive::EvidenceArchiveEntry {
                path: ARCHIVE_PATH.into(),
                contents: serde_json::to_vec(&inputs.manifest()).unwrap(),
            };
            added.push(entry);
            let directory = self.run_with(id, make, added);
            let metadata: RunMetadata =
                serde_json::from_slice(&fs::read(directory.join("run.json")).unwrap()).unwrap();
            prepare_publication(&self.root, &directory, &metadata).unwrap();
            self.stored(id)
        }

        fn affected(&self, run: &StoredRun) -> Value {
            affected_tests(&self.root, run).unwrap()
        }
    }

    fn edit_record(run: &StoredRun, edit: impl FnOnce(&mut Executions)) {
        let mut executions = recorded(run);
        edit(&mut executions);
        fs::write(
            run.directory.join(EXECUTIONS_FILE),
            serde_json::to_vec(&executions).unwrap(),
        )
        .unwrap();
    }

    fn bucket(report: &Value, key: &str) -> Vec<String> {
        report[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_manifest_of_another_schema_is_refused() {
        let project = Project::new("schema");
        let entry = crate::evidence_archive::EvidenceArchiveEntry {
            path: ARCHIVE_PATH.into(),
            contents: br#"{"schemaVersion":2,"language":"python","files":{}}"#.to_vec(),
        };
        project.run_with(
            "old",
            crate::run_store::create_analyzable_test_run,
            vec![entry],
        );
        assert_eq!(
            load_manifest(&project.stored("old")).err().unwrap(),
            "Unsupported source manifest schema; rerun tests with this version of Supercov"
        );
    }

    #[test]
    fn one_incomplete_appearance_of_a_test_makes_its_record_a_lower_bound() {
        let project = Project::new("appearances");
        let run = project.published(
            "partial",
            crate::run_store::create_partial_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        let mut report = coverage(&run).unwrap();
        let mut again = report.view.tests[0].clone();
        again.attribution = crate::coverage_report::ATTRIBUTION_EXACT.into();
        report.view.tests.push(again);
        let manifest = load_manifest(&run).unwrap().manifest;
        let executions = executions(&report, &manifest, None).unwrap();
        assert_eq!(executions.tests.len(), 1);
        assert_eq!(
            executions.tests[0].attribution,
            crate::coverage_report::ATTRIBUTION_PARTIAL
        );
    }

    /// JavaScript columns are placed in the run's sources: with none, or
    /// without the file, there is no record; a probe at no column of its
    /// line places nothing. A run with no tests records none.
    #[test]
    fn a_javascript_record_needs_the_sources_its_columns_are_in() {
        let project = Project::new("javascript-columns");
        let run = project.published(
            "partial",
            crate::run_store::create_partial_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        let mut report = coverage(&run).unwrap();
        let mut manifest = load_manifest(&run).unwrap().manifest;
        manifest.language = "javascript".into();
        assert!(executions(&report, &manifest, None).is_none());
        assert!(executions(&report, &manifest, Some(&Files::new())).is_none());
        let sources = Files::from([("src/app.js".to_owned(), APP.to_owned())]);
        let placed = executions(&report, &manifest, Some(&sources)).unwrap();
        assert!(placed.probed.is_empty(), "{:?}", placed.probed);
        report.view.tests.clear();
        let placed = executions(&report, &manifest, Some(&sources)).unwrap();
        assert!(placed.tests.is_empty());
        // Nor does a run that reached no probe place any.
        report.view.points.clear();
        let placed = executions(&report, &manifest, Some(&sources)).unwrap();
        assert!(placed.probed.is_empty() && placed.tests.is_empty());
    }

    /// A record of no tests affects none; a record that is gone or no JSON
    /// names no test files.
    #[test]
    fn a_record_of_no_tests_or_none_names_nothing() {
        let project = Project::new("no-record");
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        edit_record(&run, |executions| executions.tests.clear());
        let report = project.affected(&run);
        for key in ["affected", "undetermined", "unaffected"] {
            assert!(bucket(&report, key).is_empty(), "{report}");
        }
        assert_eq!(test_files(&run), Some(BTreeSet::new()));
        // A record that is no JSON is made again from the evidence.
        fs::write(run.directory.join(EXECUTIONS_FILE), "{").unwrap();
        let made = BTreeSet::from(["tests/app.test.js".to_owned()]);
        assert_eq!(test_files(&run), Some(made));
        // One the evidence cannot give names nothing.
        fs::remove_file(run.directory.join(EXECUTIONS_FILE)).unwrap();
        let run = without_manifest(&project, &run);
        assert_eq!(test_files(&run), None);
    }

    /// A run's kept times read back as written; a run that kept none, or
    /// whose file is a directory or no JSON, has none.
    #[test]
    fn a_run_s_times_read_back_only_from_the_file_it_kept() {
        let project = Project::new("times");
        let run = project.published(
            "timed",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        assert_eq!(read_test_times(&run), None);
        let times = vec![TestTime {
            file: "tests/app.test.js".into(),
            name: "test".into(),
            duration_ms: Some(7),
        }];
        write_times(&run.directory, &times);
        assert_eq!(read_test_times(&run), Some(times));
        fs::write(run.directory.join(TEST_TIMES_FILE), "{").unwrap();
        assert_eq!(read_test_times(&run), None);
        fs::remove_file(run.directory.join(TEST_TIMES_FILE)).unwrap();
        fs::create_dir(run.directory.join(TEST_TIMES_FILE)).unwrap();
        assert_eq!(read_test_times(&run), None);
    }

    /// A record that cannot be kept is still answered, and kept by the next
    /// query that can: a write or a rename that fails leaves no file, and
    /// no temporary file beside it.
    #[test]
    fn a_record_that_cannot_be_kept_is_answered_and_made_again() {
        let project = Project::new("record-unkept");
        let run = project.published(
            "unkept",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        for fault in [
            "fs.write#source-manifest.executions-of.write",
            "fs.rename#source-manifest.executions-of.rename",
        ] {
            let record = crate::fault::during(fault, || executions_of(&run));
            assert!(record.is_some(), "{fault}");
            let left = fs::read_dir(&run.directory)
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.contains(EXECUTIONS_FILE))
                .collect::<Vec<_>>();
            assert!(left.is_empty(), "{fault}: {left:?}");
        }
        assert_eq!(
            executions_of(&run),
            crate::fault::during("fs.read#source-manifest.executions-of.read", || {
                executions_of(&run)
            })
        );
        assert!(run.directory.join(EXECUTIONS_FILE).is_file());
    }

    /// A run's test files are the ones its times name while no query has
    /// made its record, and its record's once one has.
    #[test]
    fn a_run_s_test_files_are_read_without_analysing_it() {
        let project = Project::new("test-files");
        let run = project.published(
            "listed",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        write_times(
            &run.directory,
            &[TestTime {
                file: "tests/listed.test.js".into(),
                name: "test".into(),
                duration_ms: None,
            }],
        );
        assert_eq!(
            test_files(&run),
            Some(BTreeSet::from(["tests/listed.test.js".to_owned()]))
        );
        executions_of(&run).unwrap();
        assert_eq!(
            test_files(&run),
            Some(BTreeSet::from(["tests/app.test.js".to_owned()]))
        );
    }

    /// `run` with its archive's source manifest left out, as a run recorded
    /// before releases kept one.
    fn without_manifest(project: &Project, run: &StoredRun) -> StoredRun {
        let mut entries = read_archive(&run.evidence_path).unwrap();
        entries.retain(|entry| entry.path != ARCHIVE_PATH);
        let archive = write_archive(entries, &run.evidence_path).unwrap();
        let mut metadata = run.metadata.clone();
        metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
        metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
        fs::write(&run.metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        project.stored(&run.id)
    }

    /// A source file that is now a link out of the project, or a directory,
    /// is no longer the run's file: it was removed.
    #[test]
    fn a_source_replaced_by_a_link_out_or_a_directory_is_removed() {
        let project = Project::new("replaced");
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        let removed = "src/app.js removed (this test ran code in it)";
        let outside = project.base.join("outside.js");
        fs::write(&outside, APP).unwrap();
        fs::remove_file(project.root.join("src/app.js")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, project.root.join("src/app.js")).unwrap();
            let report = project.affected(&run);
            assert_eq!(report["affected"][0]["reasons"][0], removed, "{report}");
            fs::remove_file(project.root.join("src/app.js")).unwrap();
        }
        fs::create_dir(project.root.join("src/app.js")).unwrap();
        let report = project.affected(&run);
        assert_eq!(report["affected"][0]["reasons"][0], removed, "{report}");
    }

    /// A record naming a unit the run's manifest does not have -- written by
    /// another version, or by hand -- stands for that unit alone, which no
    /// change can name.
    #[test]
    fn a_recorded_unit_the_manifest_lacks_reaches_no_changed_unit() {
        let project = Project::new("stale-unit");
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js"],
        );
        edit_record(&run, |executions| {
            executions.tests[0]
                .files
                .insert("src/app.js".into(), vec![99]);
            executions.covered.insert("src/app.js".into(), vec![99]);
        });
        project.write("src/app.js", &APP.replace("return 1;", "return 1 + 0;"));
        let report = project.affected(&run);
        assert!(bucket(&report, "affected").is_empty(), "{report}");
        assert_eq!(bucket(&report, "unaffected"), ["test"], "{report}");
    }

    /// A merged run answers from its parents: a test is as affected as the
    /// most affected of them says, with every reason any of them gives.
    #[test]
    fn a_merge_takes_each_test_at_its_most_affected_with_all_its_reasons() {
        let project = Project::new("merge");
        let files = ["src/app.js", "tests/app.test.js"];
        let make = crate::run_store::create_analyzable_test_run;
        let ran = project.published("ran", make, &files);
        let missed = project.published("missed", make, &files);
        let failed = project.published("failed", make, &files);
        edit_record(&missed, |executions| executions.tests[0].files.clear());
        edit_record(&failed, |executions| executions.tests[0].passed = false);
        project.write("src/app.js", &APP.replace("return 1;", "return 1 + 0;"));
        let merged = |parents: &[&str]| {
            let mut run = ran.clone();
            run.id = "merged".into();
            run.metadata.merged = Some(true);
            run.metadata.parents = Some(parents.iter().map(|id| (*id).to_owned()).collect());
            project.affected(&run)
        };
        for parents in [["ran", "missed"], ["missed", "ran"]] {
            let report = merged(&parents);
            assert_eq!(bucket(&report, "affected"), ["test"], "{report}");
            assert!(bucket(&report, "unaffected").is_empty(), "{report}");
        }
        let report = merged(&["ran", "failed"]);
        assert_eq!(
            report["affected"][0]["reasons"],
            json!([
                "src/app.js: work (line 1) changed (this test ran it)",
                "did not pass in the run"
            ]),
            "{report}"
        );
        assert_eq!(report["summary"]["changedFiles"], 1, "{report}");
    }

    /// A merge keeps what each of its runs answers with, a merge of merges
    /// what theirs do: it answers as it did once they are gone from the
    /// store. A merge made by an earlier release, which kept nothing, still
    /// needs them, and says so.
    #[test]
    fn a_merge_answers_from_the_runs_it_kept_once_they_are_gone() {
        let project = Project::new("kept");
        let files = ["src/app.js", "tests/app.test.js"];
        let make = crate::run_store::create_analyzable_test_run;
        project.published("ran", make, &files);
        let missed = project.published("missed", make, &files);
        project.published("third", make, &files);
        project.published("fourth", make, &files);
        edit_record(&missed, |executions| executions.tests[0].files.clear());
        let merge = |runs: &[&str], id: &str| {
            crate::run_merge::merge_runs(
                &project.root,
                &runs.iter().map(|run| (*run).to_owned()).collect::<Vec<_>>(),
                id,
                &format!("2026-01-0{}T00:00:00.000Z", runs.len()),
                false,
            )
            .unwrap();
            project.stored(id)
        };
        merge(&["ran", "missed"], "inner");
        // An earlier release's merge, which kept nothing of its runs.
        let old = merge(&["ran", "missed"], "old");
        fs::remove_dir_all(old.directory.join(crate::run_store::PARTS_DIRECTORY)).unwrap();
        merge(&["third", "fourth"], "other");
        let outer = merge(&["inner", "other"], "outer");
        let kept = outer.directory.join("parts/inner/parts");
        assert!(kept.join("ran/run.json").is_file());
        assert!(kept.join("missed").join(EXECUTIONS_FILE).is_file());
        project.write("src/app.js", &APP.replace("return 1;", "return 1 + 0;"));
        let before = affected_tests(&project.root, &outer).unwrap();
        assert_eq!(bucket(&before, "affected"), ["test"], "{before}");
        for id in ["ran", "missed", "third", "fourth", "inner", "other"] {
            fs::remove_dir_all(project.stored(id).directory).unwrap();
        }
        assert_eq!(affected_tests(&project.root, &outer), Ok(before));
        assert_eq!(
            affected_tests(&project.root, &old).unwrap_err(),
            "Run old was merged from ran, which is no longer stored, and a merge is answered from the runs it was merged from; a merge made by a Supercov before 4.29.14 does not hold them. Merge the runs again, or measure the suite again"
        );
        // A run no query has asked what its tests ran is kept whole, linked
        // or else copied, and its record is made from what was kept once the
        // run is gone.
        project.published("bare", make, &files);
        project.published("sixth", make, &files);
        let spare = merge(&["bare", "sixth"], "spare");
        let bare = spare.directory.join("parts/bare");
        assert!(!bare.join(EXECUTIONS_FILE).exists());
        let copied = crate::fault::during("fs.hard_link#run-merge.link-or-copy.hard-link", || {
            merge(&["bare", "sixth"], "copied")
        });
        assert_eq!(
            fs::read(copied.directory.join("parts/bare/evidence.raw.gz")).unwrap(),
            fs::read(project.stored("bare").evidence_path).unwrap()
        );
        fs::remove_dir_all(copied.directory).unwrap();
        for id in ["bare", "sixth"] {
            fs::remove_dir_all(project.stored(id).directory).unwrap();
        }
        // Published after the edit above: nothing it ran has changed since.
        assert_eq!(
            bucket(
                &affected_tests(&project.root, &spare).unwrap(),
                "unaffected"
            ),
            ["test"]
        );
        assert!(bare.join(EXECUTIONS_FILE).is_file());
        // A run's kept sources are kept with it, the same file; a run that
        // kept none, as a Rust run keeps none, is kept without them. Sources
        // that can be neither linked nor copied leave the merge unmade.
        let seventh = project.published("seventh", make, &files);
        project.published("eighth", make, &files);
        fs::write(seventh.directory.join(RUN_SOURCES_FILE), b"sources").unwrap();
        let refused = crate::fault::during(
            "fs.hard_link#run-merge.link-or-copy.hard-link@2,fs.copy#run-merge.link-or-copy.copy",
            || {
                crate::run_merge::merge_runs(
                    &project.root,
                    &["seventh".to_owned(), "eighth".to_owned()],
                    "unlinked",
                    "2026-01-02T00:00:00.000Z",
                    false,
                )
            },
        );
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.starts_with("Could not keep the merged runs' records: ")),
            "{:?}",
            refused.map(|merged| merged.id)
        );
        let unsourced = merge(&["seventh", "eighth"], "unsourced");
        assert_eq!(
            fs::read(
                unsourced
                    .directory
                    .join("parts/seventh")
                    .join(RUN_SOURCES_FILE)
            )
            .unwrap(),
            b"sources"
        );
        assert!(
            unsourced
                .directory
                .join("parts/seventh")
                .join(RUN_SOURCES_FILE)
                .is_file()
        );
        assert!(
            !unsourced
                .directory
                .join("parts/eighth")
                .join(RUN_SOURCES_FILE)
                .exists()
        );
        // Merged again, the old merge's runs are gone: kept without them.
        let again = merge(&["old", "spare"], "again");
        let parts = again.directory.join("parts/old");
        assert!(parts.join("run.json").is_file());
        assert!(!parts.join(crate::run_store::PARTS_DIRECTORY).exists());
        let kept_bare = again.directory.join("parts/spare/parts/bare");
        assert!(kept_bare.join(EXECUTIONS_FILE).is_file());
        // A merge that cannot keep its runs' records is not made.
        let refused = crate::fault::during(
            "fs.create_dir_all#run-merge.keep-part.create-dir-all",
            || {
                crate::run_merge::merge_runs(
                    &project.root,
                    &["old".to_owned(), "outer".to_owned()],
                    "refused",
                    "2026-01-09T00:00:00.000Z",
                    false,
                )
            },
        );
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.starts_with("Could not keep the merged runs' records: ")),
            "{:?}",
            refused.map(|merged| merged.id)
        );
        // Nor one whose runs' metadata, records, or a merged run's own runs
        // cannot be kept: `spare` is kept second, after `old`, and its runs
        // after it.
        for fault in [
            "fs.write#run-merge.keep-part.write-metadata",
            "fs.write#run-merge.keep-part.write-executions",
            "fs.create_dir_all#run-merge.keep-part.create-dir-all@3",
            "fs.hard_link#run-merge.link-or-copy.hard-link,fs.copy#run-merge.link-or-copy.copy",
            // `old` is a merge: what it answers with is written again.
            "fs.rename#evidence-archive.write-entries.rename@2",
        ] {
            let refused = crate::fault::during(fault, || {
                crate::run_merge::merge_runs(
                    &project.root,
                    &["old".to_owned(), "spare".to_owned()],
                    "refused",
                    "2026-01-09T00:00:00.000Z",
                    false,
                )
            });
            assert!(
                refused.as_ref().is_err_and(
                    |error| error.starts_with("Could not keep the merged runs' records: ")
                ),
                "{fault}: {:?}",
                refused.map(|merged| merged.id)
            );
        }
        let unpublished =
            crate::fault::during("fs.rename#lifecycle.publish-run-with-fault.parts", || {
                crate::run_merge::merge_runs(
                    &project.root,
                    &["old".to_owned(), "outer".to_owned()],
                    "unpublished",
                    "2026-01-09T00:00:00.000Z",
                    false,
                )
            });
        assert!(
            unpublished
                .as_ref()
                .is_err_and(|error| error.starts_with("Could not publish merged run: ")),
            "{:?}",
            unpublished.map(|merged| merged.id)
        );
        assert!(!project.root.join(".supercov/runs/refused").exists());
        assert!(!project.root.join(".supercov/runs/unpublished").exists());
    }

    /// Rust: a test reaches what it names by path, a source's embedded file
    /// reaches the tests that ran the declaration embedding it, and changed
    /// code no probe measured is named.
    #[test]
    fn a_rust_test_reaches_what_it_names_and_what_its_code_embeds() {
        let project = Project::new("rust");
        let lib = "pub fn page() -> &'static str {\n    include_str!(\"../assets/page.html\")\n}\npub fn other() -> u8 {\n    1\n}\n#[cfg(windows)]\npub fn windows() -> u8 {\n    2\n}\nconst NOTE: &str = include_str!(\"../assets/note.txt\");\npub fn bytes() -> &'static [u8] {\n    include_bytes!(concat!(\"../assets/dir/\", \"a.bin\"))\n}\nconst OUT: &str = include_str!(\"../../outside.txt\");\n#[test]\nfn standalone() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn checks() {}\n}\n";
        let run_rs = "pub fn run() -> u8 {\n    1\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn runs() {}\n}\n";
        fs::create_dir_all(project.root.join("assets/dir")).unwrap();
        fs::create_dir_all(project.root.join("tests/fixtures/one")).unwrap();
        project.write("src/lib.rs", lib);
        project.write("src/run.rs", run_rs);
        project.write("src/win.rs", "pub fn only_here() {}\n");
        project.write("assets/page.html", "<p>");
        project.write("assets/note.txt", "note");
        project.write("assets/dir/a.bin", "a");
        project.write(
            "tests/cli.rs",
            "#[test]\nfn reads_one() { let _ = \"tests/fixtures/one\"; }\n#[test]\nfn reads_none() {}\n",
        );
        project.write("tests/fixtures/one/data.txt", "1");
        project.write("tests/fixtures/two.txt", "2");
        let files = [
            "src/app.js",
            "tests/app.test.js",
            "src/lib.rs",
            "src/run.rs",
            "src/win.rs",
            "assets/page.html",
            "assets/note.txt",
            "assets/dir/a.bin",
            "tests/cli.rs",
            "tests/fixtures/one/data.txt",
            "tests/fixtures/two.txt",
        ];
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &files,
        );
        let stored = load_manifest(&run).unwrap().manifest;
        let unit = |file: &str, path: &str| {
            stored.files[file]
                .code
                .as_ref()
                .unwrap()
                .units
                .iter()
                .position(|u| u.path == path)
                .unwrap()
        };
        let (page, other, ran) = (
            unit("src/lib.rs", "page"),
            unit("src/lib.rs", "other"),
            unit("src/run.rs", "run"),
        );
        edit_record(&run, |executions| {
            let template = executions.tests[0].clone();
            let record = |file: &str, name: &str, ran: Vec<(&str, usize)>| {
                let mut record = template.clone();
                record.test.file = file.into();
                record.test.name = format!("{file}::{name}");
                record.files = ran
                    .into_iter()
                    .map(|(file, unit)| (file.to_owned(), vec![unit]))
                    .collect();
                record
            };
            executions.tests = vec![
                record("tests/cli.rs", "reads_one", vec![("src/lib.rs", page)]),
                record("tests/cli.rs", "reads_none", vec![("src/lib.rs", other)]),
                record("src/lib.rs", "tests::checks", vec![("src/lib.rs", other)]),
                record("src/lib.rs", "standalone", vec![("src/lib.rs", other)]),
                record("src/lib.rs", "run::tests::runs", vec![("src/run.rs", ran)]),
            ];
            executions
                .probed
                .insert("src/lib.rs".into(), vec![page, other]);
            executions.probed.insert("src/run.rs".into(), vec![ran]);
        });
        let affected = |project: &Project| bucket(&project.affected(&run), "affected");
        // The embedded page reaches the test that ran `page` alone.
        project.write("assets/page.html", "<p>changed");
        let report = project.affected(&run);
        assert_eq!(
            bucket(&report, "affected"),
            ["tests/cli.rs::reads_one"],
            "{report}"
        );
        assert!(
            report["affected"][0]["reasons"][0]
                .as_str()
                .unwrap()
                .contains("embedded by src/lib.rs: page (line 1)")
        );
        project.write("assets/page.html", "<p>");
        // Embedded in a constant, no probe says who read it: every test that
        // ran code in the file.
        project.write("assets/note.txt", "changed");
        assert_eq!(affected(&project).len(), 4);
        project.write("assets/note.txt", "note");
        // Embedded by a directory, in a function no test ran: none.
        project.write("assets/dir/a.bin", "b");
        assert!(affected(&project).is_empty());
        project.write("assets/dir/a.bin", "a");
        // The fixture one test names reaches it alone; one no test names
        // reaches every test.
        project.write("tests/fixtures/one/data.txt", "changed");
        assert!(affected(&project).contains(&"tests/cli.rs::reads_one".to_owned()));
        assert!(!affected(&project).contains(&"tests/cli.rs::reads_none".to_owned()));
        project.write("tests/fixtures/one/data.txt", "1");
        project.write("tests/fixtures/two.txt", "changed");
        assert_eq!(affected(&project).len(), 5);
        project.write("tests/fixtures/two.txt", "2");
        // A change to test code alone reaches the tests in it, and no test
        // that only ran the file's other code.
        project.write(
            "src/lib.rs",
            &lib.replace(
                "fn checks() {}",
                "fn checks() { let _ = 1; }\n    #[test]\n    fn more() {}",
            ),
        );
        let report = project.affected(&run);
        assert_eq!(
            bucket(&report, "affected"),
            ["src/lib.rs::tests::checks"],
            "{report}"
        );
        project.write(
            "src/lib.rs",
            &lib.replace("fn standalone() {}", "fn standalone() { let _ = 1; }"),
        );
        assert_eq!(affected(&project), ["src/lib.rs::standalone"]);
        project.write("src/lib.rs", lib);
        project.write(
            "src/run.rs",
            &run_rs.replace("fn runs() {}", "fn runs() { let _ = 1; }"),
        );
        assert_eq!(affected(&project), ["src/lib.rs::run::tests::runs"]);
        // With code beside it, the change is the file's, as before.
        project.write(
            "src/run.rs",
            &format!(
                "{}pub fn added() {{}}\n",
                run_rs.replace("fn runs() {}", "fn runs() { let _ = 1; }")
            ),
        );
        assert_eq!(affected(&project), ["src/lib.rs::run::tests::runs"]);
        project.write("src/run.rs", run_rs);
        // Code the run never compiled is named; test code is not, nor is a
        // file the run measured that is gone, where nothing probed it.
        project.write(
            "src/lib.rs",
            &lib.replace("    2\n", "    3\n")
                .replace("fn checks() {}", "fn checks() { let _ = 1; }")
                .replace("fn standalone() {}", "fn standalone() { let _ = 1; }"),
        );
        let report = project.affected(&run);
        assert_eq!(
            report["unmeasured"],
            json!(["src/lib.rs: windows (line 7)"]),
            "{report}"
        );
        project.write("src/lib.rs", lib);
        fs::remove_file(project.root.join("src/win.rs")).unwrap();
        fs::remove_file(project.root.join("src/run.rs")).unwrap();
        let report = project.affected(&run);
        assert_eq!(
            report["unmeasured"],
            json!(["src/win.rs (no probe of the run measured it)"]),
            "{report}"
        );
    }

    /// A Rust or Ruby helper that only gained functions is changed: Supercov
    /// cannot tell an addition there from a change, so the tests that may
    /// load it are affected. A Python helper's added functions reach no test
    /// written before them. Asking about the Rust or Ruby one made `tests
    /// affected` panic, and its caller select every test.
    #[test]
    fn a_helper_that_only_gained_functions_reaches_its_tests_where_that_is_unknown() {
        let project = Project::new("helper-gained");
        let helpers = [
            ("tests/common/mod.rs", "pub fn setup() -> u8 {\n    1\n}\n"),
            ("spec/support.rb", "def setup\n  1\nend\n"),
            ("tests/helpers.py", "def setup():\n    return 1\n"),
        ];
        fs::create_dir_all(project.root.join("tests/common")).unwrap();
        fs::create_dir_all(project.root.join("spec")).unwrap();
        for (file, text) in helpers {
            project.write(file, text);
        }
        let mut files = vec!["src/app.js", "tests/app.test.js"];
        files.extend(helpers.iter().map(|(file, _)| *file));
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &files,
        );
        for ((file, text), (added, reason)) in helpers.into_iter().zip([
            (
                "\npub fn more() -> u8 {\n    2\n}\n",
                Some("tests/common/mod.rs changed: top level; added more (line 5) (a file tests may load)"),
            ),
            (
                "\ndef more\n  2\nend\n",
                Some("spec/support.rb changed: top level; added more (line 5) (a file tests may load)"),
            ),
            ("\n\ndef more():\n    return 2\n", None),
        ]) {
            project.write(file, &format!("{text}{added}"));
            let report = project.affected(&run);
            match reason {
                Some(reason) => {
                    assert_eq!(bucket(&report, "affected"), ["test"], "{file}: {report}");
                    assert_eq!(report["affected"][0]["reasons"], json!([reason]), "{report}");
                }
                None => {
                    assert!(bucket(&report, "affected").is_empty(), "{file}: {report}");
                    assert_eq!(bucket(&report, "unaffected"), ["test"], "{report}");
                }
            }
            project.write(file, text);
        }
    }

    #[test]
    fn a_rust_file_s_module_path_is_its_path_in_its_crate() {
        assert_eq!(rust_module_path("crates/a/src/lib.rs"), "");
        assert_eq!(rust_module_path("src/run/mod.rs"), "run");
        assert_eq!(rust_module_path("crates/a/src/run/tests.rs"), "run::tests");
        assert_eq!(rust_module_path("build.rs"), "build");
    }

    /// A JVM file whose declarations changed reaches a test whose file names
    /// one of them, unless what the test ran there, or its being the test
    /// file, already decided.
    #[test]
    fn a_test_file_naming_a_changed_jvm_class_is_affected_by_it() {
        let project = Project::new("named");
        let java = "class Converter {\n    static int size(int n) {\n        return n;\n    }\n}\n";
        project.write("src/Converter.java", java);
        let files = ["src/app.js", "tests/app.test.js", "src/Converter.java"];
        let run = project.published(
            "first",
            crate::run_store::create_analyzable_test_run,
            &files,
        );
        project.write(
            "src/Converter.java",
            &java.replace("static int size", "static long size"),
        );
        // The test file does not name it.
        let report = project.affected(&run);
        assert!(bucket(&report, "affected").is_empty(), "{report}");
        // It does.
        project.write(
            "tests/app.test.js",
            "import assert from 'node:assert/strict';\nassert.equal(work(), 1); // Converter\n",
        );
        let report = project.affected(&run);
        assert_eq!(bucket(&report, "affected"), ["test"], "{report}");
        let named = "src/Converter.java: declarations changed, and the test file names Converter (code that runs once per process is credited to the first test to reach it)";
        assert!(
            report["affected"][0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == named),
            "{report}"
        );
        // What it ran in the file decides instead, and so does the file
        // being the test's own.
        let names_it = |report: &Value| {
            report["affected"][0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == named)
        };
        edit_record(&run, |executions| {
            executions.tests[0]
                .files
                .insert("src/Converter.java".into(), vec![]);
        });
        let report = project.affected(&run);
        assert!(!names_it(&report), "{report}");
        edit_record(&run, |executions| {
            executions.tests[0].files.remove("src/Converter.java");
            executions.tests[0].test.file = "src/Converter.java".into();
        });
        let report = project.affected(&run);
        assert!(!names_it(&report), "{report}");
        assert!(
            report["affected"][0]["reasons"][0]
                .as_str()
                .unwrap()
                .starts_with("test file changed"),
            "{report}"
        );
    }

    #[test]
    fn a_short_or_generic_file_name_is_no_name_a_test_uses() {
        let java = "class Holder {\n    int n;\n}\n";
        let kotlin = "class Holder {\n    val n: Int = 1\n}\n";
        for (file, text, expected) in [
            ("src/A.java", java, ["Holder"].as_slice()),
            ("src/main.kt", kotlin, ["Holder"].as_slice()),
            ("src/Store.java", java, ["Holder", "Store"].as_slice()),
        ] {
            let before = FileFingerprint::read(file, text);
            let after = FileFingerprint::read(file, &text.replace("Holder", "Holder<T>"));
            let changes = BTreeMap::from([(
                file,
                file_change(Some(&before), Some(&after), Some(&[])).unwrap(),
            )]);
            let named = named_by_tests(&changes);
            assert_eq!(
                named[file],
                expected.iter().map(|name| (*name).to_owned()).collect(),
                "{file}"
            );
        }
    }

    /// A source added since a run reaches the tests whose own file, or a
    /// file they ran code in, imports it now, through other added files or
    /// not; one nothing of theirs imports has a reach no one can say, and is
    /// named so. A merge says what any of its runs says.
    #[test]
    fn an_added_source_reaches_the_tests_that_load_what_imports_it() {
        let project = Project::new("added");
        let files = ["src/app.js", "tests/app.test.js"];
        let inputs = crate::source_capture::capture(
            &project.root,
            "javascript",
            files.iter().map(PathBuf::from),
        )
        .unwrap();
        let entry = crate::evidence_archive::EvidenceArchiveEntry {
            path: ARCHIVE_PATH.into(),
            contents: serde_json::to_vec(&inputs.manifest()).unwrap(),
        };
        let publish = |id: &str| {
            let directory = project.run_with(
                id,
                crate::run_store::create_analyzable_test_run,
                vec![entry.clone()],
            );
            let metadata: RunMetadata =
                serde_json::from_slice(&fs::read(directory.join("run.json")).unwrap()).unwrap();
            let packed = Some(inputs.packed_sources());
            prepare_publication_with(&project.root, &directory, &metadata, None, packed).unwrap();
            project.stored(id)
        };
        // A source changed while the tests ran, so none is kept, and there is
        // no record of what each test ran.
        project.write("src/app.js", &format!("{APP}// Later.\n"));
        let changed = publish("changed");
        assert!(!changed.directory.join(RUN_SOURCES_FILE).exists());
        assert_eq!(executions_of(&changed), None);
        project.write("src/app.js", APP);
        let run = publish("added");
        let other = publish("other");
        // The test ran code in the app; another ran code elsewhere only.
        edit_record(&run, |executions| {
            executions.tests[0]
                .files
                .insert("src/app.js".into(), vec![0]);
            let mut elsewhere = executions.tests[0].clone();
            elsewhere.test.name = "elsewhere".into();
            elsewhere.test.file = "tests/other.test.js".into();
            elsewhere.files = BTreeMap::from([("src/other.js".to_owned(), vec![0])]);
            executions.tests.push(elsewhere);
        });
        // Nothing added yet.
        assert_eq!(project.affected(&run)["newFiles"], json!([]));
        project.write(
            "src/app.js",
            &format!("import {{ helper }} from './helper.js';\n{APP}"),
        );
        project.write(
            "src/helper.js",
            "import { deep } from './deep.js';\nexport const helper = deep;\n",
        );
        project.write("src/deep.js", "export const deep = 1;\n");
        project.write("src/alone.js", "export const alone = 1;\n");
        project.write(
            "tests/app.test.js",
            "import '../src/checked.js';\nassert.equal(work(), 1);\n",
        );
        project.write("src/checked.js", "export const checked = 1;\n");
        let report = project.affected(&run);
        assert_eq!(bucket(&report, "unaffected"), ["elsewhere"], "{report}");
        let reasons = report["affected"][0]["reasons"].clone();
        for reason in [
            "src/helper.js added since the run (imported by src/app.js, which this test ran code in)",
            "src/deep.js added since the run (imported by src/app.js, which this test ran code in)",
            "src/checked.js added since the run (this test's file loads it)",
        ] {
            assert!(
                reasons.as_array().unwrap().contains(&json!(reason)),
                "{reason} in {report}"
            );
        }
        assert_eq!(
            report["newFiles"],
            json!([
                {"file": "src/alone.js", "reach": "unknown, new file"},
                {"file": "src/checked.js", "importedBy": ["tests/app.test.js"]},
                {"file": "src/deep.js", "importedBy": ["src/app.js"]},
                {"file": "src/helper.js", "importedBy": ["src/app.js"]},
            ]),
            "{report}"
        );
        // A merge of runs that each say so says the same.
        let mut merged = run.clone();
        merged.id = "merged".into();
        merged.metadata.merged = Some(true);
        merged.metadata.parents = Some(vec!["added".into(), other.id.clone()]);
        assert_eq!(project.affected(&merged)["newFiles"], report["newFiles"]);
        // Roots that cannot be read now, or that hold nothing added: nothing
        // is said of added files.
        for roots in ["gone", "tests"] {
            let mut elsewhere = run.clone();
            elsewhere.metadata.source_roots = Some(vec![roots.into()]);
            assert_eq!(
                project.affected(&elsewhere)["newFiles"],
                json!([]),
                "{roots}"
            );
        }
        // A checkout that cannot be walked: the same.
        let unread = crate::fault::during(
            "fs.symlink_metadata:13#source-discovery.existing-roots",
            || project.affected(&run),
        );
        assert_eq!(unread["newFiles"], json!([]), "{unread}");
    }

    /// A published run's archive with Vitest among the runners it declares.
    fn declare_vitest(project: &Project, run: &StoredRun) -> StoredRun {
        // What each test ran is recorded from the evidence as measured.
        executions_of(run).expect("a record");
        let mut entries = read_archive(&run.evidence_path).unwrap();
        let frontend = entries
            .iter_mut()
            .find(|entry| entry.path == "frontend.json")
            .unwrap();
        let mut declaration = serde_json::from_slice::<Value>(&frontend.contents).unwrap();
        let mut vitest = declaration["runners"][0].clone();
        vitest["runner"] = json!("vitest");
        declaration["runners"].as_array_mut().unwrap().push(vitest);
        frontend.contents = serde_json::to_vec(&declaration).unwrap();
        let archive = write_archive(entries, &run.evidence_path).unwrap();
        let mut metadata = run.metadata.clone();
        metadata.raw_evidence.compressed_bytes = archive.compressed_bytes;
        metadata.raw_evidence.uncompressed_bytes = archive.uncompressed_bytes;
        fs::write(&run.metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        project.stored(&run.id)
    }

    /// A changed file no import places is one the run's tests may load
    /// only where the run says a process of it loaded or read it, or where
    /// it is in the tree of a runner the run used: another runner's test or
    /// helper selects none of its tests. A run that kept no such evidence
    /// still takes any to be loaded.
    #[test]
    fn a_file_no_import_places_reaches_a_run_that_loaded_it_or_whose_tree_holds_it() {
        let project = Project::new("unplaced");
        for directory in ["tests/unit", "tests/integration", "tests/fixtures"] {
            fs::create_dir_all(project.root.join(directory)).unwrap();
        }
        let helpers = [
            "tests/integration/other.test.js",
            "tests/integration/db.js",
            "tests/fixtures/read.json",
            "tests/unit/data.json",
        ];
        for file in helpers {
            project.write(file, "1\n");
        }
        project.write("tests/unit/vitest.config.js", "export default {};\n");
        let files = [
            [
                "src/app.js",
                "tests/app.test.js",
                "tests/unit/vitest.config.js",
            ]
            .as_slice(),
            &helpers,
        ]
        .concat();
        let reach = |loaded: Value| crate::evidence_archive::EvidenceArchiveEntry {
            path: crate::support_reach::ARCHIVE_PATH.into(),
            contents: serde_json::to_vec(&json!({"files": {}, "loaded": loaded})).unwrap(),
        };
        let make = crate::run_store::create_analyzable_test_run;
        let kept = project.published_with(
            "kept",
            make,
            &files,
            vec![reach(json!([
                "tests/app.test.js",
                "tests/fixtures/read.json"
            ]))],
        );
        let kept = declare_vitest(&project, &kept);
        let before = project.published_with("before", make, &files, vec![reach(json!(null))]);
        for file in helpers {
            project.write(file, "2\n");
        }
        let reasons = |project: &Project, run: &StoredRun| {
            let report = project.affected(run);
            report["affected"][0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|reason| reason.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            reasons(&project, &kept),
            [
                "tests/fixtures/read.json changed (a file tests may load)",
                "tests/unit/data.json changed (a file tests may load)",
            ]
        );
        assert_eq!(
            reasons(&project, &before),
            [
                "tests/fixtures/read.json changed (a file tests may load)",
                "tests/integration/db.js changed: top level (a file tests may load)",
                "tests/integration/other.test.js changed: top level (a file tests may load)",
                "tests/unit/data.json changed (a file tests may load)",
            ]
        );
        // Only another runner's files changed: none of the run's tests.
        project.write("tests/fixtures/read.json", "1\n");
        project.write("tests/unit/data.json", "1\n");
        let report = project.affected(&kept);
        assert!(bucket(&report, "affected").is_empty(), "{report}");

        // A runner configured at the root holds every file in its tree; a
        // test whose imports cannot all be followed is judged by the
        // evidence alone.
        let project = Project::new("unplaced-root");
        fs::create_dir_all(project.root.join("tests/integration")).unwrap();
        project.write("tests/integration/db.js", "1\n");
        project.write("vitest.config.js", "export default {};\n");
        project.write(
            "tests/app.test.js",
            "const name = process.env.HELPER;\nawait import(name);\n",
        );
        let files = [
            "src/app.js",
            "tests/app.test.js",
            "vitest.config.js",
            "tests/integration/db.js",
        ];
        let root = project.published_with(
            "root",
            make,
            &files,
            vec![reach(json!(["tests/app.test.js"]))],
        );
        let root = declare_vitest(&project, &root);
        let open = project.published_with(
            "open",
            make,
            &files,
            vec![reach(json!(["tests/app.test.js"]))],
        );
        project.write("tests/integration/db.js", "2\n");
        assert_eq!(
            reasons(&project, &root),
            ["tests/integration/db.js changed: top level (a file tests may load)"]
        );
        let report = project.affected(&open);
        assert!(bucket(&report, "affected").is_empty(), "{report}");
        assert_eq!(report["changedFiles"][0]["file"], "tests/integration/db.js");
    }

    /// A helper a serving process loaded for a test, which the test's own
    /// file imports too, reaches it through the import.
    #[test]
    fn a_served_helper_the_test_imports_reaches_it_through_the_import() {
        let project = Project::new("served");
        fs::create_dir_all(project.root.join("tests/helpers")).unwrap();
        project.write("tests/helpers/server.js", "export const port = 1;\n");
        project.write(
            "tests/app.test.js",
            "import assert from 'node:assert/strict';\nimport { port } from './helpers/server.js';\nassert.equal(port, 1);\n",
        );
        let reach = crate::evidence_archive::EvidenceArchiveEntry {
            path: crate::support_reach::ARCHIVE_PATH.into(),
            contents: serde_json::to_vec(&json!({
                "files": {"tests/helpers/server.js": ["t1"]},
                "names": {"t1": "test"},
            }))
            .unwrap(),
        };
        let run = project.published_with(
            "first",
            crate::run_store::create_analyzable_test_run,
            &["src/app.js", "tests/app.test.js", "tests/helpers/server.js"],
            vec![reach],
        );
        project.write("tests/helpers/server.js", "export const port = 2;\n");
        let report = project.affected(&run);
        assert_eq!(
            report["affected"][0]["reasons"],
            json!(["tests/helpers/server.js changed: top level (this test's file loads it)"]),
            "{report}"
        );
    }
}
