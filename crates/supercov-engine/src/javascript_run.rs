//! Rust-owned JavaScript execution for the public Supercov engine.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use supercov_contracts::{
    AttributionPrecision, ExecutionModel, FrontendAttribution, FrontendLimitation,
    FrontendLimitationScope, FrontendRunDeclaration, FrontendRunnerDeclaration,
    LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::{
    coverage_report::{
        CheckedTestResult, PersistedCoverageModel, RawTestResult, Told, javascript_coverage_model,
    },
    evidence_archive::{EvidenceArchiveEntry, EvidenceDirectory, collect_sources},
    integrity::{FrontendIntegrityInputs, create_run_integrity},
    javascript_frontend::{JavascriptFrontend, RuntimeFiles, kept_path},
    js_kept::Kept,
    lifecycle::{
        ProjectLock, RunState, RunStateStatus, finalize_published_run, interrupt_run_state,
        recover_abandoned_runs, remove_stored_tree_deferred, update_run_state, write_run_state,
    },
    orchestration::{
        ExecutionPhase, ExecutionPlan, OrchestrationError, PhaseKind, execute_plan_with_supervisor,
    },
    process_supervision::{
        CommandSpec, ForwardedSignal, ProcessSupervisor, SupervisionOptions, positive_milliseconds,
    },
    project_discovery::discover_coverage_project,
    run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings},
    served_tests::ServedTest,
    workspace::{
        cached_workspace_path, output_baseline_of, prepare_timed_workspace,
        prune_cached_workspace_sources, sync_command_outputs,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectJavascriptRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip)]
    pub watchdog_program: Option<PathBuf>,
    /// Strong mutation (`docs/design/strong-mutation.md`): run the command
    /// over a copy with every mutant behind a switch, driven by the plan, and
    /// publish no run. `None` for an ordinary run.
    #[serde(skip)]
    pub strong: Option<StrongRun>,
}

pub use crate::strong_driver::StrongRun;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectJavascriptRunResult {
    pub run_id: String,
    pub run_directory: PathBuf,
    pub workspace: PathBuf,
    pub exit_code: i32,
    pub assertion_calls: usize,
    pub recovered_runs: Vec<String>,
    pub metadata: RunMetadata,
    /// The runs of servers the suite drove, published beside this one, by
    /// language.
    pub server_runs: Vec<(String, PathBuf)>,
    /// The project's build script, when the command did not run it. The copy
    /// starts without build output, so a suite that needs it fails; the
    /// caller says so when the failure is not a test's.
    #[serde(skip)]
    pub unrun_build: Vec<String>,
    /// The tests that failed, where the command did. None where the run
    /// recorded no test, or nobody asks.
    #[serde(skip)]
    pub failed_tests: Option<Vec<String>>,
}

#[derive(Debug)]
pub enum DirectJavascriptRunError {
    Interrupted {
        signal: ForwardedSignal,
        exit_code: i32,
        timings: RunTimings,
        total_ms: f64,
    },
    Failed(String),
}

impl std::fmt::Display for DirectJavascriptRunError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Interrupted { signal, .. } => {
                write!(formatter, "interrupted by {}", signal.name())
            }
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for DirectJavascriptRunError {}

impl From<String> for DirectJavascriptRunError {
    fn from(value: String) -> Self {
        Self::Failed(value)
    }
}

fn javascript_runner_declaration(
    runner: String,
    results: &[&CheckedTestResult],
) -> FrontendRunnerDeclaration {
    let exact_test = results.iter().all(|raw| {
        raw.test_id
            .as_deref()
            .is_some_and(|value| !value.is_empty())
            && raw
                .scope
                .as_ref()
                .is_none_or(|scope| raw.test_id.as_deref() == Some(scope.test_id.as_str()))
    });
    let exact_worker = results.iter().all(|raw| {
        !raw.observed()
            || raw
                .scope
                .as_ref()
                .is_some_and(|scope| !scope.worker_id.is_empty())
    });
    let exact_retry = results.iter().all(|raw| {
        raw.retry.is_some()
            && raw
                .scope
                .as_ref()
                .is_none_or(|scope| raw.retry == Some(scope.retry))
    });
    let contextual = !results.is_empty() && exact_test && exact_worker && exact_retry;
    let precision = |exact| {
        if exact {
            AttributionPrecision::Exact
        } else {
            AttributionPrecision::Unavailable
        }
    };
    let attribution = FrontendAttribution {
        run: AttributionPrecision::Exact,
        worker: precision(contextual),
        test: precision(contextual),
        retry: precision(contextual),
        phase: precision(contextual),
        action: precision(contextual),
        assertion: precision(contextual),
    };
    let mut limitations = Vec::new();
    if !contextual {
        for (suffix, scope) in [
            ("worker", FrontendLimitationScope::Worker),
            ("test", FrontendLimitationScope::Test),
            ("retry", FrontendLimitationScope::Retry),
            ("phase", FrontendLimitationScope::Phase),
            ("action", FrontendLimitationScope::Action),
            ("assertion", FrontendLimitationScope::Assertion),
        ] {
            limitations.push(FrontendLimitation {
                id: format!("{runner}-no-{suffix}").replace(':', "-"),
                scopes: vec![scope],
                reason: format!(
                    "Runner {runner} did not expose exact {suffix} identity for every result"
                ),
            });
        }
    }
    FrontendRunnerDeclaration {
        runner,
        execution_model: if contextual {
            ExecutionModel::ParallelContextPropagated
        } else {
            ExecutionModel::ParallelUnattributed
        },
        attribution,
        limitations,
    }
}

/// `parse` of each record, on every core, in the records' order; the error of
/// the first record in that order that fails. Workers take the next record
/// when done with one: records run from bytes to megabytes.
fn parse_records_in_order<R: Sync, T: Send>(
    records: &[R],
    parse: impl Fn(&R) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(records.len().max(1));
    if threads <= 1 {
        return records.iter().map(&parse).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut parsed = std::thread::scope(|scope| {
        let workers = (0..threads)
            .map(|_| {
                crate::threads::spawn_scoped(scope, || {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(record) = records.get(index) else {
                            return done;
                        };
                        done.push((index, parse(record)));
                    }
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_else(crate::threads::rethrow))
            .collect::<Vec<_>>()
    });
    parsed.sort_unstable_by_key(|(index, _)| *index);
    parsed.into_iter().map(|(_, result)| result).collect()
}

/// Every test's record in archive order, then checked on every core: one after
/// another on the run's own thread, a large Vitest run's records were most of
/// its evidence step. The first record in order that fails is the error, as
/// when they were read in turn.
fn test_results(entries: &[EvidenceArchiveEntry]) -> Result<Vec<CheckedTestResult>, String> {
    let mut records = Vec::<(&[u8], &str, Option<usize>)>::new();
    for entry in entries {
        if entry.path == "mcdc.json" || entry.path.ends_with("/mcdc.json") {
            records.push((&entry.contents, &entry.path, None));
        } else if entry.path == "mcdc.jsonl" || entry.path.ends_with(".mcdc.jsonl") {
            if !entry.contents.ends_with(b"\n") {
                return Err(format!("{} does not end with a newline", entry.path));
            }
            let (before, mut start) = (records.len(), 0);
            let ends = memchr::memchr_iter(b'\n', &entry.contents).enumerate();
            records.extend(ends.map(|(index, end)| {
                let record = &entry.contents[start..end];
                start = end + 1;
                (record, entry.path.as_str(), Some(index + 1))
            }));
            let mut lines = records[before..].iter();
            if let Some(blank) = lines.position(|(record, ..)| record.is_empty()) {
                return Err(format!(
                    "{} contains a blank record at line {}",
                    entry.path,
                    blank + 1
                ));
            }
        }
    }
    parse_records_in_order(&records, |(bytes, path, line)| {
        serde_json::from_slice::<CheckedTestResult>(bytes).map_err(|error| match line {
            None => format!("invalid {path}: {error}"),
            Some(line) => format!("invalid {path} record at line {line}: {error}"),
        })
    })
}

/// Bun appends snapshots while a callback runs. The newline commits one
/// complete snapshot. A process stopped partway through the next one leaves
/// the previous outcome and assertion phases intact. Keep the same single
/// record in the archive as a writer that replaces its file atomically.
fn last_bun_snapshot(entry: &mut EvidenceArchiveEntry) -> Result<(), String> {
    let Some(attempt) = entry.path.strip_suffix(".bun.jsonl") else {
        return Ok(());
    };
    if !attempt.starts_with("attempt-") || attempt.contains('/') {
        return Ok(());
    }
    let bytes = &entry.contents;
    let end = memchr::memrchr(b'\n', bytes)
        .ok_or_else(|| format!("{} has no complete Bun snapshot", entry.path))?;
    let start = memchr::memrchr(b'\n', &bytes[..end]).map_or(0, |at| at + 1);
    entry.path = format!("{attempt}/mcdc.json");
    entry.contents = bytes[start..end].to_vec();
    Ok(())
}

/// A short Bun callback leaves several snapshots in a single writer's file.
/// Reduce them to the same entries and order as one file per attempt. Once
/// an attempt has its own file, that file contains every subsequent update.
fn bun_snapshots(entries: &mut Vec<EvidenceArchiveEntry>) -> Result<(), String> {
    let shared = |e: &EvidenceArchiveEntry| {
        e.path.starts_with("snapshots-") && e.path.ends_with(".bun") && !e.path.contains('/')
    };
    if entries.iter().any(shared) {
        let mut latest = BTreeMap::new();
        for entry in entries.iter().filter(|e| shared(e)) {
            let invalid = || format!("invalid Bun snapshot in {}", entry.path);
            if entry.contents.is_empty() {
                return Err(invalid());
            }
            for line in entry.contents.split_inclusive(|b| *b == b'\n') {
                let at = memchr::memchr(b'\t', line).ok_or_else(invalid)?;
                let id = &line[..at];
                if id.is_empty() || !id.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') {
                    return Err(invalid());
                }
                let id = std::str::from_utf8(id).expect("ASCII");
                let path = format!("attempt-{id}.bun.jsonl");
                if line.ends_with(b"\n") {
                    latest.insert(path, &line[at + 1..]);
                } else if !latest.contains_key(&path) {
                    return Err(invalid());
                }
            }
        }
        for entry in entries.iter() {
            latest.remove(&entry.path);
        }
        let records = latest
            .into_iter()
            .map(|(path, line)| EvidenceArchiveEntry {
                path,
                contents: line.to_vec(),
            })
            .collect::<Vec<_>>();
        entries.retain(|entry| !shared(entry));
        entries.extend(records);
        entries.sort_by(|a, b| a.path.cmp(&b.path));
    }
    entries.iter_mut().try_for_each(last_bun_snapshot)
}

fn javascript_archive_entries(
    mut entries: Vec<EvidenceArchiveEntry>,
    limitations: &[String],
    run_id: &str,
    exit_code: i32,
) -> Result<(Vec<EvidenceArchiveEntry>, Vec<CheckedTestResult>), String> {
    bun_snapshots(&mut entries)?;
    let mend = |entry: &mut EvidenceArchiveEntry| crate::recorded_json::mend(&mut entry.contents);
    let mut results = match test_results(&entries) {
        // The archive has what can be read of a test's title.
        Err(_) if entries.iter_mut().map(mend).fold(false, |a, b| a | b) => test_results(&entries),
        results => results,
    }?;
    if results.is_empty() {
        let status = match exit_code {
            0 => "passed",
            supercov_contracts::COMMAND_TIMEOUT_EXIT_CODE => "timedOut",
            _ => "failed",
        };
        let command_result = RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(format!("command:{run_id}")),
            scope: None,
            test: "Test command".into(),
            test_file: None,
            title: Some("Test command".into()),
            retry: Some(0),
            status: Some(status.into()),
            expected_status: None,
            flaky: false,
            provenance: crate::coverage_report::TestProvenance {
                runner: "command".into(),
                kind: "setup".into(),
                project: None,
                source: "engine".into(),
                tags: Vec::new(),
            },
            role: "setup".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: vec![],
            runtime: vec![],
            browser: vec![],
            server: vec![],
        };
        let contents = serde_json::to_vec(&command_result).expect("plain data serializes");
        results.push(serde_json::from_slice(&contents).expect("a result reads what it wrote"));
        entries.push(EvidenceArchiveEntry {
            path: "results/command/mcdc.json".into(),
            contents,
        });
    }
    let mut by_runner = BTreeMap::<String, Vec<&CheckedTestResult>>::new();
    results.iter().for_each(|result| {
        by_runner
            .entry(result.provenance.runner.clone())
            .or_default()
            .push(result);
    });
    if entries
        .iter()
        .any(|entry| entry.path.starts_with("server/background/") && entry.path.ends_with(".jsonl"))
    {
        by_runner.entry("background".into()).or_default();
    }
    let declaration = FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "javascript".into(),
        frontend_version: "javascript-owned-v1".into(),
        language: "javascript".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: by_runner
            .into_iter()
            .map(|(runner, results)| javascript_runner_declaration(runner, &results))
            .collect(),
        structural_limitations: limitations.to_vec(),
    };
    entries.push(EvidenceArchiveEntry {
        path: "coverage-model.json".into(),
        contents: serde_json::to_vec(
            &PersistedCoverageModel::from_declaration(&javascript_coverage_model())
                .expect("JavaScript coverage model is contract-valid"),
        )
        .expect("plain data serializes"),
    });
    entries.push(EvidenceArchiveEntry {
        path: "frontend.json".into(),
        contents: serde_json::to_vec(&declaration).expect("plain data serializes"),
    });
    Ok((entries, results))
}

/// What a run's tests left, and what is needed to read it.
struct Gathering<'a> {
    /// What the frontend made of the sources, archived with the evidence.
    sources: Vec<EvidenceArchiveEntry>,
    evidence: &'a Path,
    server_evidence: PathBuf,
    limitations: &'a [String],
    run_id: &'a str,
    exit_code: i32,
    workspace: &'a Path,
    /// What ran in containers with the run's settings: the relay that gives
    /// them those is Unix's alone.
    #[cfg(unix)]
    containers: &'a crate::docker_proxy::Journal,
    #[cfg(unix)]
    other_servers: bool,
}

/// What a run's tests left, read and checked.
struct Gathered {
    entries: Vec<EvidenceArchiveEntry>,
    /// What a splitter balances parts by, kept with the run once it is
    /// published.
    times: Vec<crate::source_manifest::TestTime>,
    /// What is said of it.
    warnings: Vec<String>,
    /// Whether the command started a build itself.
    started_build: bool,
    /// See [`DirectJavascriptRunResult::failed_tests`].
    failed_tests: Option<Vec<String>>,
}

/// The tests among `records` that failed, where the command did.
fn failed_tests<'r>(
    exit_code: i32,
    records: impl Iterator<Item = Told<'r>>,
) -> Option<Vec<String>> {
    let records = (exit_code != 0).then_some(records);
    records.and_then(crate::coverage_report::failed_tests)
}

impl Gathering<'_> {
    fn gather(self) -> Result<Gathered, String> {
        let entries = collect_sources(
            self.sources,
            &[
                EvidenceDirectory {
                    directory: self.evidence.to_owned(),
                    prefix: None,
                },
                EvidenceDirectory {
                    directory: self.server_evidence,
                    prefix: Some("server".into()),
                },
            ],
        )
        .map_err(|error| error.to_string())?;
        let (entries, results) =
            javascript_archive_entries(entries, self.limitations, self.run_id, self.exit_code)?;
        let times = crate::coverage_report::test_times(&results);
        let failed_tests = failed_tests(self.exit_code, results.iter().map(|test| test.told()));
        let mut warnings = Vec::new();
        #[cfg(unix)]
        warnings.extend(nothing_came_back(
            self.containers,
            self.other_servers,
            &entries,
        ));
        warnings.extend(crashed(&entries));
        let (started_build, failed_builds) = started_builds(&entries, self.workspace);
        warnings.extend(failed_builds);
        Ok(Gathered {
            entries,
            times,
            warnings,
            started_build,
            failed_tests,
        })
    }
}

struct RunCleanup {
    /// What the next run takes from this one, while it is written.
    keeping: Vec<crate::threads::Thread<()>>,
    /// The run's state, while it is written.
    recording: Option<crate::threads::Thread<Result<(), String>>>,
    /// The copy, while it is cleared.
    clearing: Option<crate::threads::Thread<()>>,
    root: PathBuf,
    run_id: String,
    started_at: String,
    lock: ProjectLock,
    /// The copy, until it is cleared.
    workspace: Option<PathBuf>,
    state_written: bool,
    terminal_recorded: bool,
}

impl RunCleanup {
    fn lock(&self) -> &ProjectLock {
        &self.lock
    }

    fn set_workspace(&mut self, workspace: PathBuf) {
        self.workspace = Some(workspace);
    }

    /// Records that the run is under way in `workspace`, for a later run to
    /// clear up after it should it die. The disk is waited for beside what
    /// is left to do before the tests ([`Self::recorded`]).
    fn record(&mut self, workspace: &Path) {
        let root = self.root.clone();
        let state = RunState {
            id: self.run_id.clone(),
            pid: std::process::id(),
            root: root.display().to_string(),
            workspace: workspace.display().to_string(),
            started_at: self.started_at.clone(),
            updated_at: self.started_at.clone(),
            status: RunStateStatus::Testing,
            signal: None,
            error: None,
        };
        self.state_written = true;
        self.recording = Some(crate::threads::spawn(move || {
            crate::fault::aside(|| {
                // fault-site: javascript-run.run-cleanup.record
                write_run_state(&root, &state).map_err(|error| error.to_string())
            })
        }));
    }

    /// Waits until the run is recorded.
    fn recorded(&mut self) -> Result<(), String> {
        self.recording.take().map_or(Ok(()), |recording| {
            recording.join().unwrap_or_else(crate::threads::rethrow)
        })
    }

    fn mark_terminal(&mut self) {
        self.terminal_recorded = true;
    }

    /// Takes the evidence and the sources out of the copy, once nothing
    /// reads either any more, and empties the trash of them: beside whatever
    /// is left of the run, as nothing but its end waits for that. Best
    /// effort: the next run replaces the whole copy.
    fn clear_copy(&mut self) {
        let Some(workspace) = self.workspace.take() else {
            return;
        };
        let (root, keeping) = (self.root.clone(), std::mem::take(&mut self.keeping));
        self.clearing = Some(crate::threads::spawn(move || {
            // Node's compile cache leaves from beside the evidence.
            keeping
                .into_iter()
                .for_each(|keeping| keeping.join().unwrap_or_else(crate::threads::rethrow));
            crate::fault::aside(|| {
                [".supercov/evidence", ".supercov/server-evidence"]
                    .iter()
                    .for_each(|evidence| {
                        let _ = crate::lifecycle::remove_scratch_tree_deferred(
                            &root,
                            &workspace.join(evidence),
                        );
                    });
                let keep_workspace =
                    std::env::var("SUPERCOV_KEEP_WORKSPACE").is_ok_and(|value| !value.is_empty());
                if !keep_workspace {
                    let _ = prune_cached_workspace_sources(&root, &workspace);
                }
            });
            crate::lifecycle::sweep_trash_in_background(&root);
        }));
    }
}

impl Drop for RunCleanup {
    fn drop(&mut self) {
        self.clear_copy();
        // Without a copy, nothing waited for these yet.
        std::mem::take(&mut self.keeping)
            .into_iter()
            .chain(self.clearing.take())
            .for_each(|thread| thread.join().unwrap_or_else(crate::threads::rethrow));
        let _ = self.recorded();
        if self.state_written && !self.terminal_recorded {
            let _ = update_run_state(
                &self.root,
                &self.run_id,
                RunStateStatus::Failed,
                &self.started_at,
                Some("the run stopped before it finished".into()),
            );
        }
        let _ = self.lock.release();
    }
}

fn now_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn rounded_millisecond(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// A strong pass's progress lines say what its command does every few
/// seconds (`mutants test`): its process tree is listed only once it has
/// run this long, not every minute.
const STRONG_DIAGNOSTIC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(600);

fn supervision_options(strong: bool) -> Result<SupervisionOptions, String> {
    let defaults = SupervisionOptions {
        diagnostic_interval: if strong {
            STRONG_DIAGNOSTIC_INTERVAL
        } else {
            SupervisionOptions::default().diagnostic_interval
        },
        ..SupervisionOptions::default()
    };
    Ok(SupervisionOptions {
        diagnostic_interval: positive_milliseconds(
            std::env::var("SUPERCOV_DIAGNOSTIC_INTERVAL_MS")
                .ok()
                .as_deref(),
            "SUPERCOV_DIAGNOSTIC_INTERVAL_MS",
        )
        .map_err(|error| error.to_string())?
        .unwrap_or(defaults.diagnostic_interval),
        timeout: positive_milliseconds(
            std::env::var("SUPERCOV_COMMAND_TIMEOUT_MS").ok().as_deref(),
            "SUPERCOV_COMMAND_TIMEOUT_MS",
        )
        .map_err(|error| error.to_string())?,
        termination_grace: defaults.termination_grace,
    })
}

fn remove_derived_pnpm_config(environment: &mut BTreeMap<OsString, OsString>) {
    // `npx supercov` is itself launched by npm, which exports project `.npmrc`
    // keys as `npm_config_*`. pnpm-only keys then make every nested npm process
    // print a second set of "Unknown env config" warnings. They have no npm
    // semantics (npm 11 reports them as unknown), so do not leak those derived
    // environment aliases into the user's already-configured test command.
    const PNPM_ONLY_NPM_CONFIG: &[&str] = &[
        "npm_config_auto_install_peers",
        "npm_config_enable_pre_post_scripts",
        "npm_config_shamefully_hoist",
    ];
    environment.retain(|key, _| {
        let key = key.to_string_lossy().to_ascii_lowercase();
        !PNPM_ONLY_NPM_CONFIG.contains(&key.as_str())
    });
}

fn environment_with(values: BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    let mut environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
    remove_derived_pnpm_config(&mut environment);
    values.into_iter().for_each(|(key, value)| {
        environment.retain(|existing, _| !existing.to_string_lossy().eq_ignore_ascii_case(&key));
        environment.insert(key.into(), value.into());
    });
    environment.into_iter().collect()
}

/// Where Playwright is told to keep the test files it compiles.
const PLAYWRIGHT_CACHE_VARIABLE: &str = "PWTEST_CACHE_DIR";

/// Beside the copies whose files it holds, and removed with them.
pub fn playwright_transform_cache(root: &Path) -> PathBuf {
    crate::workspace::workspace_container(root).join("caches/playwright-transform")
}

// Node checks each entry against the module source and uses separate
// directories for different runtimes. Charge at least one block per entry
// so even empty files and old version directories consume the budget.
// Inspect links themselves, never the trees they point to.
fn node_cache_fits(path: &Path) -> bool {
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let mut budget = 128 * 1024 * 1024_u64;
    let mut directory = path.to_owned();
    let mut pending = Vec::new();
    loop {
        // fault-site: javascript-run.node-cache-fits.read-dir
        let Ok(entries) = crate::fault_fs::read_dir(directory) else {
            return false;
        };
        for entry in entries {
            let Ok((entry, metadata)) =
                entry.and_then(|e| e.metadata().map(|metadata| (e, metadata)))
            else {
                return false;
            };
            let Some(left) = budget.checked_sub(metadata.len().max(4096)) else {
                return false;
            };
            budget = left;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if !metadata.is_file() {
                return false;
            }
        }
        match pending.pop() {
            Some(next) => directory = next,
            None => return true,
        }
    }
}

/// The command's process, on its way while the copy is made
/// (`early_start.rs`).
#[cfg(unix)]
fn start_early(
    request: &DirectJavascriptRunRequest,
    root: &Path,
    workspace: &Path,
) -> crate::threads::Thread<Option<crate::early_start::EarlyStart>> {
    let command = request.command.clone();
    let watchdog = request
        .watchdog_program
        .clone()
        // The project's first run has no copy yet, nor a folder for one.
        .filter(|_| request.strong.is_none() && workspace.is_dir());
    let wait = crate::workspace::workspace_container(root).join("wait.cjs");
    let (project, workspace) = (root.to_owned(), workspace.to_owned());
    crate::threads::spawn(move || {
        crate::fault::aside(|| {
            let watchdog = watchdog?;
            const WAIT: &str = include_str!("../runtime-assets/javascript/wait.cjs");
            if std::fs::read_to_string(&wait).ok().as_deref() != Some(WAIT) {
                // fault-site: javascript-run.start-early.wait
                crate::lifecycle::atomic_cache_write(&project, &wait, WAIT.as_bytes()).ok()?;
            }
            crate::early_start::EarlyStart::node(
                &command,
                &workspace,
                environment_with(BTreeMap::new()),
                &node_options(&crate::javascript_frontend::preload(&workspace)),
                &wait,
                &watchdog,
            )
        })
    })
}

fn node_options(preload: &Path) -> String {
    // The register import must be ABSOLUTE: node resolves a relative
    // `--import` against each child process's OWN working directory, and
    // monorepo runners spawn tasks inside package directories. turbo running
    // `packages/react#build` resolved `.supercov/register.mjs` against
    // `packages/react/` and aborted every task with ERR_MODULE_NOT_FOUND.
    let preload = std::path::absolute(preload).unwrap_or_else(|_| preload.to_path_buf());
    // And it must be a URL, not a path: Node reads a bare `C:\...` as a URL
    // with scheme `c:` and refuses it, so on Windows the first Node child died
    // at startup and the suite reported only that its exit code was 1. The
    // JavaScript runtime already passes this import as a file URL; so does
    // this.
    [
        std::env::var("NODE_OPTIONS").ok(),
        Some(own_node_options(&preload)),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Supercov's part of `NODE_OPTIONS`, without the shell's. Beside the
/// preload, the hook that has V8's coverage files read through the copies is
/// required: Node's test runner loads no `--import` preload in its own
/// process, which reads its test files' coverage.
fn own_node_options(preload: &Path) -> String {
    let coverage = node_option_value(
        &preload
            .with_file_name("v8CoverageHook.cjs")
            .display()
            .to_string(),
    );
    format!(
        "--enable-source-maps --import={} --require={coverage}",
        crate::workspace::file_url(preload)
    )
}

/// `value` as one `NODE_OPTIONS` value. Node splits `NODE_OPTIONS` at spaces
/// except inside double quotes, and inside them a backslash escapes the
/// character after it: a quoted `C:\Users\a b\hook.cjs` reached Node as
/// `C:Usersa bhook.cjs`, and every Node process of a Windows project whose
/// path had a space died at startup. Quoted only where it has a space, as
/// outside quotes a backslash is itself.
pub(crate) fn node_option_value(value: &str) -> String {
    if value.contains(' ') {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

/// Fingerprint the current JavaScript project using the same discovery and
/// runtime-shim inputs as a Rust-owned execution. Query callers deliberately
/// treat failure as "staleness unavailable", matching the frozen CLI contract.
pub fn current_javascript_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut environment = std::env::vars().collect::<BTreeMap<_, _>>();
    // The roots the run was measured under, not this shell's. A run recorded
    // with the variable and queried from a shell without it discovered a
    // different scope and read as stale -- or, where automatic discovery found
    // nothing, stopped being checked at all.
    match source_roots.filter(|roots| !roots.is_empty()) {
        Some(roots) => {
            environment.insert(
                crate::source_discovery::SOURCE_ROOTS_VARIABLE.into(),
                roots.join(","),
            );
        }
        None => {
            environment.remove(crate::source_discovery::SOURCE_ROOTS_VARIABLE);
        }
    }
    let project = discover_coverage_project(root, &environment, command)
        .map_err(|error| error.to_string())?;
    let frontend = FrontendIntegrityInputs::embedded_javascript();
    create_run_integrity(root, &project, &frontend).map_err(|error| error.to_string())
}

/// Execute one JavaScript suite with every language-neutral stage owned by
/// Rust. Target-language runtime and runner adapters remain generated shims.
fn run_javascript(
    request: &DirectJavascriptRunRequest,
    diagnostics: &mut dyn std::io::Write,
) -> Result<Finished, DirectJavascriptRunError> {
    if request.command.is_empty() {
        return Err(DirectJavascriptRunError::Failed(
            "test command must not be empty".into(),
        ));
    }
    // A strong pass instruments its copy with the mutants behind switches,
    // in this process and in the test's; set back when the run ends.
    let _strong = StrongModeGuard::set(request.strong.as_ref());
    let total_started = Instant::now();
    let initialization_started = Instant::now();
    // fault-site: javascript-run.root
    let root = crate::workspace::canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let nonce = now_nonce();
    let run_id = request.run_id.clone().unwrap_or(format!("rust-{nonce}"));
    let started_at = request
        .started_at
        .clone()
        .unwrap_or(format!("unix-ms-{nonce}"));
    let lock =
        ProjectLock::acquire(&root, &run_id, &started_at).map_err(|error| error.to_string())?;
    let mut cleanup = RunCleanup {
        keeping: Vec::new(),
        recording: None,
        clearing: None,
        root: root.clone(),
        run_id: run_id.clone(),
        started_at: started_at.clone(),
        lock,
        workspace: None,
        state_written: false,
        terminal_recorded: false,
    };
    // What the run before this one made of the project's files is read while
    // this one looks which files there are, and so is what Node compiled in
    // it: only the first copy's lock owns that. It is taken into this run,
    // leaving Vitest scripts and authored lengths run-local. Concurrent
    // copies and mutation passes use their own scratch space.
    let prior_workspace = cached_workspace_path(&root, cleanup.lock());
    let retained = (cleanup.lock().copy() == 1 && request.strong.is_none())
        .then(|| crate::workspace::workspace_container(&root).join("node-compile"));
    let kept = {
        let (path, retained) = (kept_path(&prior_workspace), retained.clone());
        crate::threads::spawn(move || {
            crate::fault::aside(|| {
                let fits = retained.is_some_and(|saved| node_cache_fits(&saved));
                (Kept::read(&path), fits)
            })
        })
    };
    // The files that are no source, and what git says of the checkout, are
    // looked for beside the sources.
    let project_files = {
        let root = root.clone();
        crate::threads::spawn(move || {
            crate::fault::aside(|| {
                let files = crate::integrity::ProjectFiles::of(&root);
                (files, crate::rust_wasm::RustWasmServer::present(&root))
            })
        })
    };
    let git = crate::integrity::GitBeside::of(&root);
    #[cfg(unix)]
    let early = start_early(request, &root, &prior_workspace);
    // Two copies' runtimes in one process, where a suite runs Supercov, keep
    // apart by this name.
    let collector_id = format!(
        "collector-{}",
        crate::source_manifest::digest(&root.as_os_str().as_encoded_bytes())
    );
    // Git makes the copy's repository, its dependencies are linked and
    // Supercov's runtime is written while the project is read and copied.
    let beside =
        crate::workspace::beside_copy(&root, cleanup.lock()).map_err(|error| error.to_string())?;
    let dependencies = crate::workspace::Dependencies::start(
        &root,
        &request.command,
        beside("dependencies"),
        prior_workspace.clone(),
    );
    let runtime = RuntimeFiles::start(beside("runtime"), &collector_id);
    let repository = crate::workspace::WorkspaceRepository::start(&root, beside("repository"));
    let environment = std::env::vars().collect::<BTreeMap<_, _>>();
    let recovered_runs =
        recover_abandoned_runs(&root, &started_at).map_err(|error| error.to_string())?;
    if !recovered_runs.is_empty() {
        let _ = writeln!(
            diagnostics,
            "[supercov] recovered abandoned run(s): {}",
            recovered_runs.join(", ")
        );
    }
    let source_roots = crate::source_discovery::configured_source_roots(&environment);
    let project = crate::project_discovery::discover_coverage_project_of_any_size(
        &root,
        &environment,
        &request.command,
    )
    .map_err(|error| error.to_string())?;
    // Browser tests may drive a server in another language -- Python, Ruby,
    // Go, Java/Kotlin, a Rust Worker -- whose source the probes measure in
    // the copy the suite runs in. Without one, a project
    // with no JavaScript source has nothing to measure.
    let browser_suite = project.playwright_config.is_some();
    let serves_python = browser_suite
        && crate::python_project::discover_python_files(&root)
            .is_ok_and(|files| !files.sources.is_empty());
    let serves_ruby = browser_suite
        && crate::ruby_project::discover_ruby_files(&root)
            .is_ok_and(|files| !files.sources.is_empty());
    let serves_go = browser_suite
        && (root.join("go.mod").is_file()
            || !crate::go_project::workspace_modules(&root).is_empty());
    let serves_rust_worker = browser_suite && crate::rust_worker::RustWorkerServer::present(&root);
    // A wasm library any JavaScript suite may load, not only a browser one.
    let (project_files, serves_rust_wasm) =
        project_files.join().unwrap_or_else(crate::threads::rethrow);
    let serves_jvm = browser_suite
        && [
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "src/main/java",
            "src/main/kotlin",
        ]
        .iter()
        .any(|name| root.join(name).exists());
    if project.source_files.is_empty()
        && !serves_python
        && !serves_ruby
        && !serves_go
        && !serves_jvm
        && !serves_rust_worker
        && !serves_rust_wasm
    {
        return Err(
            crate::project_discovery::no_source_error(&root, &environment)
                .to_string()
                .into(),
        );
    }
    let inputs = project_files
        .and_then(|files| crate::integrity::JavascriptInputs::read(&root, &project, files))
        .map_err(|error| error.to_string())?;
    let source_inputs = std::sync::Arc::clone(&inputs.captured);
    // The tests are told the run's fingerprint: until they start it is made
    // beside the copy.
    let fingerprinting = crate::threads::spawn(move || {
        let frontend = FrontendIntegrityInputs::embedded_javascript();
        let integrity = inputs.integrity(&frontend);
        integrity.expect("Supercov's own digests are well formed")
    });
    let frontend = JavascriptFrontend::of(&project, &source_inputs.files, &collector_id)
        .map_err(|error| error.to_string())?;
    let placed = frontend.placed();
    let initialization_ms = elapsed_ms(initialization_started);
    // A server's plan is prepared while the workspace is copied and the
    // JavaScript instrumented: parsing a large Python tree took a third of a
    // second of every run, server or not.
    let prepare_servers = |workspace: PathBuf| {
        let (root, run_id, command) = (root.clone(), run_id.clone(), request.command.clone());
        move || -> Result<Vec<Server>, String> {
            let mut servers = Vec::new();
            if serves_python
                && let Some(server) =
                    crate::python_run::PythonServer::prepare(&root, &workspace, &run_id, &command)?
            {
                servers.push(Server::Python(server));
            }
            if serves_ruby
                && let Some(server) =
                    crate::ruby_run::RubyServer::prepare(&root, &workspace, &run_id, &command)?
            {
                servers.push(Server::Ruby(server));
            }
            Ok(servers)
        }
    };
    // Where the servers are prepared for: the copy as it was found, which a
    // run beside this one may take first.
    let prepared_for = crate::fault::or(
        "copy-moved",
        || prior_workspace.with_file_name("moved"),
        || prior_workspace.clone(),
    );
    let preparing_servers = crate::threads::spawn(prepare_servers(prepared_for.clone()));

    let workspace_started = Instant::now();
    let (kept, retained_fits) = kept.join().unwrap_or_else(crate::threads::rethrow);
    // What the copy gets of a source depends on its text and not on the copy,
    // so both are made at once.
    let (made, copied) = crate::threads::both(
        || frontend.make(kept),
        || -> Result<_, String> {
            let progress = crate::progress::ProgressLine::start("preparing isolated workspace");
            let copy = prepare_timed_workspace(&root, cleanup.lock(), &placed, dependencies)
                .map_err(|error| error.to_string())?;
            drop(progress);
            let workspace = &copy.workspace;
            cleanup.set_workspace(workspace.clone());
            // The workspace this one replaced is in the trash now.
            crate::lifecycle::sweep_trash_in_background(&root);
            if let Err(error) = repository.place(workspace)
                && std::env::var_os("SUPERCOV_DEBUG").is_some()
            {
                eprintln!("[supercov] the workspace has no git repository of its own: {error}");
            }
            let workspace_preparation_ms = elapsed_ms(workspace_started);
            let _ = writeln!(
                diagnostics,
                "[supercov] instrumenting isolated workspace {}",
                workspace.display()
            );
            // Build output this checkout holds and the copy starts without,
            // where the command does not build: said before the suite runs.
            // Said only after a failed run, it came at the end of a
            // nine-minute suite that never had a chance.
            let missing = missing_build_output(&root, workspace);
            if !project.unrun_build.is_empty() && !missing.is_empty() {
                let _ = writeln!(
                    diagnostics,
                    "{}",
                    missing_build_output_note(
                        &missing,
                        workspace,
                        &project.unrun_build,
                        &request.command
                    )
                );
            }
            cleanup.record(workspace);
            let progress = crate::progress::ProgressLine::start("instrumenting sources");
            Ok((copy, workspace_preparation_ms, Instant::now(), progress))
        },
    );
    let (copy, workspace_preparation_ms, adapter_started, instrumentation_progress) = copied?;
    let mut frontend = made
        .and_then(|made| made.place(&copy, runtime))
        .map_err(|error| error.to_string())?;
    let workspace = copy.workspace;
    crate::workspace::keep_supercov_out_of_scans(&workspace);
    drop(instrumentation_progress);
    cleanup
        .keeping
        .extend(frontend.to_keep.take().map(|to_keep| {
            let path = kept_path(&workspace);
            // One that cannot be kept is made again.
            crate::threads::spawn(move || crate::fault::aside(|| drop(to_keep.keep(&path))))
        }));
    let adapter_setup_ms = elapsed_ms(adapter_started);
    if let Some(detail) = crate::javascript_frontend::setup_timing_detail() {
        let _ = writeln!(diagnostics, "[supercov] {detail}");
    }

    let mut servers = preparing_servers
        .join()
        .unwrap_or_else(crate::threads::rethrow)?;
    // Prepared for where the workspace was to be; one moved since is
    // prepared again for where it is.
    if workspace != prepared_for && !servers.is_empty() {
        servers = prepare_servers(workspace.clone())()?;
    }
    // Go, Java and Kotlin are rewritten in the copy, so they wait for it.
    if serves_go
        && let Some(server) =
            crate::go_run::GoServer::prepare(&root, &workspace, &run_id, &request.command)?
    {
        servers.push(Server::Go(server));
    }
    if serves_jvm
        && let Some(server) =
            crate::jvm_run::JvmServer::prepare(&root, &workspace, &run_id, &request.command)?
    {
        servers.push(Server::Jvm(server));
    }
    // A Rust Worker is instrumented in the copy too, and `wrangler dev`
    // builds it there when the suite starts it; in a strong pass it is built
    // there with the mutants switched in, each request running its test's.
    let mut worker_strong = None;
    if serves_rust_worker && let Some(strong) = &request.strong {
        worker_strong = Some(crate::rust_worker::switch_for_strong_pass(
            &root,
            &workspace,
            strong,
            diagnostics,
        )?);
    } else if serves_rust_worker {
        servers.extend(
            crate::rust_worker::RustWorkerServer::prepare(
                &root,
                &workspace,
                &run_id,
                &request.command,
                diagnostics,
            )?
            .into_iter()
            .map(Server::RustWorker),
        );
    }
    // A strong pass switches the wasm crates' mutants in where a run
    // instruments them.
    let mut wasm_strong = None;
    if serves_rust_wasm && let Some(strong) = &request.strong {
        wasm_strong = Some(crate::rust_wasm::switch_for_strong_pass(
            &root,
            &workspace,
            strong,
            diagnostics,
        )?);
    } else if serves_rust_wasm {
        servers.extend(
            crate::rust_wasm::RustWasmServer::prepare(
                &root,
                &workspace,
                &workspace.join(".supercov/server-evidence"),
                &run_id,
                &request.command,
            )?
            .into_iter()
            .map(Server::RustWasm),
        );
    }
    if project.source_files.is_empty()
        && servers.is_empty()
        && wasm_strong.is_none()
        && worker_strong.is_none()
    {
        return Err(
            crate::project_discovery::no_source_error(&root, &environment)
                .to_string()
                .into(),
        );
    }
    for server in &servers {
        let _ = writeln!(
            diagnostics,
            "[supercov] measuring {} {language} source file(s) in any {language} server the tests start",
            server.source_files(),
            language = server.language(),
        );
    }

    // Only the command's own effects flow back to the real project
    // afterwards: from here on, nothing else is written to the copy but in
    // Supercov's own directory.
    let mut baseline = Some({
        let (workspace, beside) = (workspace.clone(), copy.beside);
        crate::threads::spawn(move || {
            crate::fault::aside(|| output_baseline_of(&workspace, beside))
        })
    });

    let evidence_relative = format!(".supercov/evidence/{run_id}");
    let evidence_directory = workspace.join(&evidence_relative);
    let server_evidence_root = workspace.join(".supercov/server-evidence");
    let diagnostic_owner = workspace.join(format!(".supercov/diagnostic-owner-{run_id}"));
    // Where the tests' processes note a file asked for by its path that the
    // copy did not have (`moduleHooks.cjs`).
    let missing_loads = workspace
        .join(".supercov")
        .join(format!("missing-loads-{run_id}.jsonl"));
    // Where the tests' processes keep the code V8 compiled for instrumented
    // modules, for the processes after them (`installCompileCache` in
    // `vitestCache.cjs`): beside the run's evidence, never archived with it, and
    // removed with the rest of that tree once the run is published.
    let compile_cache = workspace
        .join(".supercov/evidence")
        .join(format!("compile-cache-{run_id}"));
    let node_cache = compile_cache.join("node");
    if let Some(saved) = &retained {
        if retained_fits {
            let _ = std::fs::create_dir_all(&compile_cache);
            let _ = std::fs::rename(saved, &node_cache);
        } else {
            let _ = crate::lifecycle::remove_scratch_tree_deferred(&root, saved);
        }
    }
    let mut integrity = fingerprinting
        .join()
        .unwrap_or_else(crate::threads::rethrow);
    let mut overrides: BTreeMap<String, String> = BTreeMap::from([
        ("NODE_OPTIONS".into(), node_options(&frontend.preload_path)),
        (
            "BUN_OPTIONS".into(),
            format!(
                "{} {}",
                serde_json::to_string(&format!(
                    "--preload={}",
                    frontend
                        .preload_path
                        .with_file_name("bunTest.mjs")
                        .display()
                ))
                .expect("a preload argument is a JSON string"),
                environment.get("BUN_OPTIONS").map_or("", String::as_str)
            ),
        ),
        ("SUPERCOV_CJS_INTERCEPT".into(), "1".into()),
        ("SUPERCOV_DIRECT_INSTRUMENTATION".into(), "1".into()),
        // tap measures its own coverage and fails a run short of 100%. Under
        // Supercov it measures the instrumented copies, whose probes are
        // branches the suite was never meant to cover: minimatch passed all
        // 6,236 tests and still failed. Its report stays; only the gate goes.
        ("TAP_ALLOW_INCOMPLETE_COVERAGE".into(), "1".into()),
        // Must be absolute: monorepo runners spawn test processes with a
        // package directory as cwd, and a relative evidence directory made
        // every per-test record land beside the package, never collected.
        (
            "SUPERCOV_EVIDENCE_DIR".into(),
            evidence_directory.display().to_string(),
        ),
        (
            "SUPERCOV_COMPILE_CACHE".into(),
            compile_cache.display().to_string(),
        ),
        (
            "SUPERCOV_DIAGNOSTIC_OWNER_FILE".into(),
            diagnostic_owner.display().to_string(),
        ),
        (
            "SUPERCOV_EXECUTION_FINGERPRINT".into(),
            integrity.fingerprint.execution.clone(),
        ),
        (
            "SUPERCOV_EXECUTION_LOG".into(),
            evidence_directory
                .join("execution.jsonl")
                .display()
                .to_string(),
        ),
        (
            "SUPERCOV_MISSING_LOADS".into(),
            missing_loads.display().to_string(),
        ),
        (
            "SUPERCOV_PROJECT_ROOT".into(),
            workspace.display().to_string(),
        ),
        ("SUPERCOV_RUN_ID".into(), run_id.clone()),
        // Before any file was read for the copy.
        ("SUPERCOV_STARTED_AT".into(), nonce.to_string()),
        (
            "SUPERCOV_SERVER_EVIDENCE_ROOT".into(),
            server_evidence_root.display().to_string(),
        ),
        (
            "SUPERCOV_SOURCE_PROJECT_ROOT".into(),
            root.display().to_string(),
        ),
    ]);
    // Playwright keeps each test file it compiles in the system's temporary
    // directory, the code in one file and its source map in another, and
    // takes the code without looking for the map. macOS removes files there
    // that nothing has read for three days, and the two are not read alike:
    // the maps went, and every frame and test location of a suite came out
    // at the compiled code's lines (`app.spec.ts:50:1` for line 17, a code
    // frame of other tests' lines) until the code was three days unread too.
    // The copy's compiled files are kept with the copy instead. A cache
    // someone chose is theirs.
    if std::env::var_os(PLAYWRIGHT_CACHE_VARIABLE).is_none_or(|value| value.is_empty()) {
        overrides.insert(
            PLAYWRIGHT_CACHE_VARIABLE.into(),
            playwright_transform_cache(&root).display().to_string(),
        );
    }
    // A wrapped npm/pnpm/yarn script can launch either runner several process
    // generations later. The preload is the discovery boundary, so always
    // provide both generated configs; each runner ignores the unrelated one.
    overrides.insert(
        "SUPERCOV_GENERATED_VITEST_CONFIG".into(),
        frontend.vitest_config_path.display().to_string(),
    );
    overrides.insert(
        "SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG".into(),
        frontend.playwright_config_path.display().to_string(),
    );
    overrides.insert(
        "SUPERCOV_PLAYWRIGHT_MODULE".into(),
        project.playwright_module.clone(),
    );
    overrides.insert(
        "SUPERCOV_PLAYWRIGHT_TEST_EXPORT".into(),
        project.playwright_test_export.clone(),
    );
    if let Some(strong) = &request.strong {
        overrides.insert("SUPERCOV_STRONG".into(), "1".into());
        overrides.insert(
            "SUPERCOV_STRONG_PLAN".into(),
            strong.plan.display().to_string(),
        );
        overrides.insert(
            "SUPERCOV_STRONG_RESULTS".into(),
            strong.results.display().to_string(),
        );
        // A process that runs out of heap says which it was, in a report.
        let options = format!(
            "{} {}",
            overrides["NODE_OPTIONS"],
            strong.node_report_options()
        );
        overrides.insert("NODE_OPTIONS".into(), options);
        overrides.extend(wasm_strong.clone().unwrap_or_default());
        overrides.extend(worker_strong.clone().unwrap_or_default());
        if let Some(files) = strong.switched_files() {
            let mut files = files.into_iter().collect::<Vec<_>>();
            files.sort();
            let path = strong.switched_files_path();
            // fault-site: javascript-run.run-javascript.write-1
            crate::fault_fs::write(
                &path,
                serde_json::to_vec(&files).expect("plain data serializes"),
            )
            .map_err(|error| format!("{}: {error}", path.display()))?;
            let _ = writeln!(
                diagnostics,
                "[supercov] strong pass: switches in {} of {} source file(s)",
                files.len(),
                project.source_files.len()
            );
            overrides.insert("SUPERCOV_STRONG_FILES".into(), path.display().to_string());
        }
    }
    overrides.insert(
        "SUPERCOV_PLAYWRIGHT_WRAPPER".into(),
        "./.supercov/node_modules/playwright.mjs".into(),
    );
    if let Some(original) = project
        .playwright_config
        .as_ref()
        .and_then(|path| path.strip_prefix(&root).ok())
        .map(|path| workspace.join(path))
    {
        overrides.insert(
            "SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG".into(),
            original.display().to_string(),
        );
    }
    for server in &servers {
        server.environment().into_iter().for_each(|(name, value)| {
            // A server's preload joins the suite's own.
            let value = if name == "NODE_OPTIONS" {
                overrides
                    .get(&name)
                    .map_or_else(|| value.clone(), |options| format!("{options} {value}"))
            } else {
                value
            };
            overrides.insert(name, value);
        });
    }
    // `uv run` syncs the environment before it runs, and the copy's is the
    // project's own, linked in: a sync rewrote the project's editable install
    // to point at the copy, and regenerated a `hatch-vcs` version file that
    // then came back to the project as a change. The environment is used as
    // it is; a command that wants it synced syncs it first, in the project.
    if crate::workspace::links_a_virtual_environment(&workspace)
        && std::env::var_os("UV_NO_SYNC").is_none()
    {
        overrides.insert("UV_NO_SYNC".into(), "1".into());
    }
    // What each process a browser suite starts loads, reads and serves, so a
    // change to a mock server's files affects only the tests it served
    // (support_reach.rs).
    let support_directory = workspace.join(".supercov/support").join(&run_id);
    if project.playwright_config.is_some() {
        overrides.insert(
            crate::support_reach::DIRECTORY_VARIABLE.into(),
            support_directory.display().to_string(),
        );
    }
    // What TypeScript's own command starts its native compiler with
    // (native_typescript.rs).
    if let Some(binary) = crate::source_tools::launching_binary() {
        overrides.insert(
            "SUPERCOV_EXECUTABLE".into(),
            binary.to_string_lossy().into_owned(),
        );
    }
    // A tool that judges source as text, started without a package manager
    // or installed outside the project, is found through PATH.
    if let Some(path) = crate::source_tools::path_with_launchers(&workspace)
        && let Some(path) = crate::fault::or("launcher-path-text", || None, || path.to_str())
    {
        overrides.insert("PATH".into(), path.to_owned());
    }
    // A server built from the copy runs in a container nothing of the run
    // reaches: the suite's Docker clients reach the daemon through a relay
    // that hands it the run's settings (`start_docker_relay`).
    #[cfg(unix)]
    let docker_state = root.join(".supercov/work").join(&run_id).join("docker");
    #[cfg(unix)]
    // There is JavaScript source or a server here: a run with neither ended
    // above.
    let mut docker_proxy =
        crate::docker_proxy::upstream_socket(&environment).and_then(|upstream| {
            start_docker_relay(
                &root,
                &workspace,
                &docker_state,
                &frontend.preload_path,
                &servers,
                upstream,
                &environment,
                &mut overrides,
                diagnostics,
            )
        });
    // What bootstrap.cjs installs in a process that runs the workspace without
    // these settings: one started in a container or VM the workspace is
    // mounted into. It moves `root` to where it sees the workspace from.
    let settings = serde_json::json!({
        "root": workspace.display().to_string(),
        "environment": overrides
            .iter()
            .filter(|(name, _)| name.starts_with("SUPERCOV_"))
            .collect::<BTreeMap<_, _>>(),
    });
    let settings_path = frontend.preload_path.with_file_name("run.json");
    // fault-site: javascript-run.run-javascript.write-2
    crate::fault_fs::write(
        &settings_path,
        serde_json::to_vec(&settings).expect("plain data serializes"),
    )
    .map_err(|error| format!("{}: {error}", settings_path.display()))?;
    // What the tools of a command before this one changed in the source has
    // been applied or let go; this command starts from the project as it is.
    let _ = crate::source_tools::clear_source_changes(&workspace);
    // A strong pass may start the command again for a mutant that must run
    // alone (`run_strong_restarts`), with these settings and its own.
    let strong_overrides = request.strong.as_ref().map(|_| overrides.clone());
    // The command, and nothing before it.
    let command = match &request.strong {
        Some(strong) => strong_command(strong, &request.command, &workspace),
        None => request.command.clone(),
    };
    let plan = ExecutionPlan {
        preparation: Vec::new(),
        test: ExecutionPhase {
            name: "test".into(),
            kind: PhaseKind::Test,
            command: CommandSpec {
                program: command[0].clone().into(),
                arguments: command[1..].iter().map(OsString::from).collect(),
                cwd: workspace.clone(),
                environment: Some(environment_with(overrides)),
                // A strong pass's command prints its stages: they go to a
                // log beside its results, and the answer alone to stdout.
                captured_output: request
                    .strong
                    .as_ref()
                    .map(|strong| strong.results.with_extension("log")),
                keep_failed_output: true,
                console: None,
            },
        },
    };
    let options = supervision_options(request.strong.is_some())?;
    let watchdog_program = request.watchdog_program.as_ref().ok_or_else(|| {
        DirectJavascriptRunError::Failed(
            "the JavaScript run is missing its crash-containment executable".into(),
        )
    })?;
    let supervisor = ProcessSupervisor::new_crash_safe(watchdog_program)
        .map_err(|error| DirectJavascriptRunError::Failed(error.to_string()))?;
    #[cfg(unix)]
    let supervisor = supervisor.with_early(early.join().unwrap_or_else(crate::threads::rethrow));
    let mut output_baseline = None;
    let recorded = source_inputs.kept_beside_tests(&root);
    let execution = match execute_plan_with_supervisor(
        &supervisor,
        &plan,
        options,
        diagnostics,
        |phase, diagnostics| {
            let failed = |reason: String| OrchestrationError::PhaseSetup {
                phase: phase.name.clone(),
                reason,
            };
            // The one phase there is asks for it once.
            let taken = baseline.take().expect("a run has one phase");
            let taken = taken.join().unwrap_or_else(crate::threads::rethrow);
            output_baseline = Some(taken.map_err(|error| failed(error.to_string()))?);
            if frontend.assertion_calls > 0 {
                writeln!(
                    diagnostics,
                    "[supercov] attributed {} native node:assert call(s)",
                    frontend.assertion_calls
                )
                .map_err(|error| failed(error.to_string()))?;
            }
            writeln!(
                diagnostics,
                "[supercov] running in isolated workspace: {}",
                shell_words(&request.command)
            )
            .map_err(|error| failed(error.to_string()))?;
            cleanup.recorded().map_err(failed)
        },
    ) {
        Ok(execution) => execution,
        Err(error) => {
            let message = error.to_string();
            let state_updated = crate::fault::or(
                "failed-run-state",
                || false,
                || {
                    update_run_state(
                        &root,
                        &run_id,
                        RunStateStatus::Failed,
                        &started_at,
                        Some(message.clone()),
                    )
                    .is_ok()
                },
            );
            if state_updated {
                cleanup.mark_terminal();
            }
            return Err(message.into());
        }
    };
    rewrite_v8_coverage(&workspace);
    // A server left running writes its last window when stopped. What the
    // run's settings were given to is kept, to say so when nothing came back.
    #[cfg(unix)]
    let in_containers = match docker_proxy.take() {
        Some(proxy) => {
            proxy.finish();
            let journal = crate::docker_proxy::journal(&docker_state.join("containers.jsonl"));
            for note in &journal.notes {
                let _ = writeln!(diagnostics, "[supercov] {note}");
            }
            journal
        }
        None => crate::docker_proxy::Journal::default(),
    };
    // First stop containers and restore access to what they wrote in
    // the copy. A cache moved out before then can remain owned by root.
    cleanup.keeping.extend(retained.map(|saved| {
        crate::threads::spawn(move || {
            crate::fault::aside(|| {
                if node_cache_fits(&node_cache) {
                    let _ = std::fs::rename(node_cache, saved);
                }
            });
        })
    }));
    let test_command_ms = execution
        .phases
        .iter()
        .find(|phase| phase.kind == PhaseKind::Test)
        .map_or(0.0, |phase| phase.duration_ms as f64);
    // A stopped pass keeps the verdicts of what it finished.
    if let Some(strong) = &request.strong {
        judge_playwright_pass(
            strong,
            None,
            &workspace,
            execution.interrupted_signal.is_some(),
        );
    }
    if let Some(signal) = execution.interrupted_signal {
        // fault-site: javascript-run.run-javascript.interrupt-run-state
        interrupt_run_state(&root, &run_id, &started_at, signal.name())
            .map_err(|error| error.to_string())?;
        cleanup.mark_terminal();
        return Err(DirectJavascriptRunError::Interrupted {
            signal,
            exit_code: execution.exit_code,
            timings: RunTimings {
                initialization_ms: rounded_millisecond(initialization_ms),
                workspace_preparation_ms: rounded_millisecond(workspace_preparation_ms),
                adapter_setup_ms: rounded_millisecond(adapter_setup_ms),
                instrumented_build_ms: 0.0,
                test_command_ms: rounded_millisecond(test_command_ms),
                evidence_publication_ms: 0.0,
            },
            total_ms: rounded_millisecond(elapsed_ms(total_started)),
        });
    }
    // A strong pass publishes no run and leaves the working tree alone: its
    // verdicts are in the results file the driver wrote.
    if let (Some(strong), Some(overrides)) = (&request.strong, strong_overrides) {
        run_strong_restarts(
            strong,
            &request.command,
            &workspace,
            overrides,
            &supervisor,
            options,
            diagnostics,
        )?;
        // fault-site: javascript-run.run-javascript.update-run-state-2
        update_run_state(&root, &run_id, RunStateStatus::Complete, &started_at, None)
            .map_err(|error| error.to_string())?;
        cleanup.mark_terminal();
        let _ = remove_stored_tree_deferred(&root, &root.join(".supercov/work").join(&run_id));
        // Its verdicts are in its results: it publishes no run.
        return Ok(Finished::strong(execution.exit_code));
    }
    let publication_started = Instant::now();
    // What the tests left is read while what the command made goes back to
    // the project: neither writes what the other reads.
    let gathering = (!project.source_files.is_empty()).then_some(Gathering {
        sources: frontend.evidence,
        evidence: &evidence_directory,
        server_evidence: server_evidence_root.join(&run_id),
        limitations: &frontend.limitations,
        run_id: &run_id,
        exit_code: execution.exit_code,
        workspace: &workspace,
        #[cfg(unix)]
        containers: &in_containers,
        #[cfg(unix)]
        other_servers: !servers.is_empty(),
    });
    let given_back = || -> Result<_, String> {
        // The checkout as it was before anything is written back to it.
        integrity.git = git.said();
        // Leave the real working tree as the command alone would have:
        // updated snapshots, generated fixtures, and reports belong in the
        // repository, not in the cache. Deletions and instrumented-source
        // rewrites are reported, never propagated.
        // Taken as the first phase began, which a run that got here did.
        let baseline = &output_baseline.expect("the first phase took the output baseline");
        let protected = project
            .source_files
            .iter()
            .map(PathBuf::from)
            .collect::<std::collections::BTreeSet<_>>();
        let outputs = sync_command_outputs(&root, &workspace, baseline, &protected)
            .map_err(|error| error.to_string())?;
        // What the command created or changed in the copy, synced back or not.
        let written_by_command = outputs
            .synced_paths
            .iter()
            .chain(&outputs.skipped_instrumented)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect::<std::collections::BTreeSet<_>>();
        if outputs.synced > 0 {
            let _ = writeln!(
                diagnostics,
                "[supercov] synced {} file(s) the command created or changed back to the project: {}",
                outputs.synced,
                crate::workspace::summarize_paths(&outputs.synced_paths)
            );
        }
        if !outputs.skipped_instrumented.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] {} file(s) stayed in the isolated workspace: they are instrumented copies, or were built from them, and must not overwrite your project: {}",
                outputs.skipped_instrumented.len(),
                crate::workspace::summarize_paths(&outputs.skipped_instrumented)
            );
        }
        // A formatter or a fixer the command ran changed source files. The
        // tests ran the copy instrumented from the text before, so that is
        // what this run measured; the project gets the change, as it does
        // when the command runs alone.
        match crate::source_tools::apply_source_changes(&root, &workspace) {
            Ok(changes) => {
                if !changes.applied.is_empty() {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] the command's tools changed {} source file(s), now changed in the project too: {}; this run measured them as they were before",
                        changes.applied.len(),
                        crate::workspace::summarize_paths(&changes.applied)
                    );
                }
                if !changes.kept_back.is_empty() {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] the command's tools changed {} source file(s) that were edited in the project while it ran; those changes were not applied: {}",
                        changes.kept_back.len(),
                        crate::workspace::summarize_paths(&changes.kept_back)
                    );
                }
            }
            Err(error) => {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] the source changes the command's tools made could not be applied to the project: {error}"
                );
            }
        }
        if !outputs.deleted_in_workspace.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] the command deleted {} file(s) in the isolated workspace; deletions are not propagated to the project: {}",
                outputs.deleted_in_workspace.len(),
                crate::workspace::summarize_paths(&outputs.deleted_in_workspace)
            );
        }
        // A test that failed on a file the project has and the copy does
        // not: the copy leaves out build output, and when nothing built it
        // there the failures read as broken tests. Said, with why.
        // The build to name, where the command runs none: the project's own,
        // ahead of the command as given.
        let build_hint = || {
            if project.unrun_build.is_empty() {
                "supercov -- sh -c \"npm run build && npm test\"".to_owned()
            } else {
                build_first(
                    &missing_build_output(&root, &workspace),
                    &project.unrun_build,
                    &request.command,
                )
            }
        };
        // Files of the checkout the tests loaded by its own path, which the
        // copy did not have: they ran unmeasured, and their sources read as
        // not run. Said here and kept with the run for its queries.
        let outside = loaded_outside(&root, &missing_loads, &project.source_files);
        for load in &outside {
            let credited = if load.sources.is_empty() {
                "no source of the run is credited for it".to_owned()
            } else {
                format!(
                    "{} {} not credited for it",
                    load.sources.join(", "),
                    if load.sources.len() == 1 { "is" } else { "are" }
                )
            };
            let stale = if load.older_than.is_empty() {
                String::new()
            } else {
                format!(
                    ", and it is older than {}, so the tests ran code from before its last change",
                    load.older_than.join(", ")
                )
            };
            let _ = writeln!(
                diagnostics,
                "[supercov] warning: the tests loaded {} from the project, outside the measured copy, which has no such file: {credited}{stale}. Build in the measured command, so the tests load the copy's build: `{}`",
                load.built,
                build_hint()
            );
        }
        let left_out = left_out_loads(&root, &workspace, &missing_loads);
        if execution.exit_code != 0 && !left_out.is_empty() {
            const NAMED: usize = 4;
            let mut named = left_out
                .iter()
                .take(NAMED)
                .map(|file| file.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            if left_out.len() > NAMED {
                named.push_str(&format!(" and {} more", left_out.len() - NAMED));
            }
            // A command that builds already was not short of a build: its
            // build failed, or wrote elsewhere, and saying to add one sent
            // its author after the wrong thing.
            let _ = if command_builds(&request.command, &workspace) {
                writeln!(
                    diagnostics,
                    "[supercov] warning: the tests could not load {named}, which the project has and its isolated copy does not. The command builds, and its build did not make them in the copy: if the build failed, its output above says why"
                )
            } else {
                writeln!(
                    diagnostics,
                    "[supercov] warning: the tests could not load {named}, which the project has and its isolated copy does not. The copy leaves out build output (dist/, build/ and the like), and nothing built it there: build in the measured command, as `{}`",
                    build_hint()
                )
            };
        }
        let _ = std::fs::remove_file(&missing_loads);

        // Read before the evidence is archived and removed.
        servers
            .iter_mut()
            .for_each(|server| server.read_evidence(&run_id));
        let served = if servers.is_empty() && !support_directory.is_dir() {
            Vec::new()
        } else {
            crate::served_tests::read(&evidence_directory)
        };
        let mut support = crate::support_reach::read(&support_directory, &workspace, &served);
        // What the servers read that the command wrote itself is no input.
        if let Some(support) = &mut support {
            let generated = support.leave_out_generated(&root, &written_by_command);
            if !generated.is_empty() {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] {} file(s) the servers read were written by the command and are not tracked, so they are not inputs of the run: {}",
                    generated.len(),
                    crate::run_merge::listed(&generated)
                );
            }
        }
        Ok((outside, served, support))
    };
    let (gathered, given_back) =
        crate::threads::both(|| gathering.map(Gathering::gather), given_back);
    let (outside, served, support) = given_back?;
    let Some(gathered) = gathered.transpose()? else {
        // Only the servers were measured: the first published is the run,
        // any other beside it.
        let metadata = RunMetadata {
            id: run_id.clone(),
            started_at: started_at.clone(),
            duration_ms: rounded_millisecond(elapsed_ms(total_started)),
            command: request.command.clone(),
            test_exit_code: Some(execution.exit_code),
            integrity: integrity.clone(),
            raw_evidence: RawEvidenceMetadata::default(),
            isolated_build: Some(true),
            instrumented_build_cache: None,
            timings: Some(RunTimings {
                initialization_ms: rounded_millisecond(initialization_ms),
                workspace_preparation_ms: rounded_millisecond(workspace_preparation_ms),
                adapter_setup_ms: rounded_millisecond(adapter_setup_ms),
                instrumented_build_ms: 0.0,
                test_command_ms: rounded_millisecond(test_command_ms),
                evidence_publication_ms: 0.0,
            }),
            merged: None,
            parents: None,
            source_roots: source_roots.clone(),
            copy: Some(cleanup.lock().copy()),
            merged_across: None,
            recorded_by: None,
            companions: None,
            supersedes: None,
            measured_as: None,
            metrics: None,
        };
        // Each server's run is built before any is published, so each can
        // name the others: the first under the command's run id, which `runs
        // latest` reads, and the rest under ids that sort after it.
        let mut built = Vec::new();
        let mut failure = None;
        // Never empty: a project with no source and no server was refused.
        servers.into_iter().for_each(|server| {
            let language = server.language();
            let prepared = crate::fault::or(
                "server-unpublished",
                || Ok(None),
                || {
                    crate::fault::or(
                        "server-publish",
                        || Err("injected fault at server-publish".to_owned()),
                        || server.build_run(&root, &run_id, &metadata, &served, diagnostics),
                    )
                },
            );
            match prepared {
                Ok(Some(publish)) => built.push((language, publish)),
                Ok(None) => {}
                Err(error) => {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] the {language} server's run could not be published: {error}"
                    );
                    failure.get_or_insert(error);
                }
            }
        });
        let named = built
            .iter()
            .enumerate()
            .map(|(nth, (language, _))| {
                let id = if nth == 0 {
                    run_id.clone()
                } else {
                    companion_run_id(&run_id, nth)
                };
                (id, *language)
            })
            .collect::<Vec<_>>();
        let mut published = None;
        let mut server_runs = Vec::new();
        for (nth, (language, publish)) in built.into_iter().enumerate() {
            let companions = named
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != nth)
                .map(|(_, (id, language))| crate::run_store::CompanionRun {
                    id: id.clone(),
                    language: (*language).into(),
                    role: "server".into(),
                })
                .collect::<Vec<_>>();
            let id = named[nth].0.clone();
            let server_metadata = RunMetadata {
                id: id.clone(),
                companions: (!companions.is_empty()).then_some(companions),
                ..metadata.clone()
            };
            match publish(server_metadata, diagnostics) {
                Ok(run) if nth == 0 => published = Some(run),
                Ok((directory, _)) => {
                    // fault-site: javascript-run.run-javascript.finalize-published-run-1
                    finalize_published_run(&root, &id).map_err(|error| error.to_string())?;
                    server_runs.push((language.to_owned(), directory));
                }
                Err(error) => {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] the {language} server's run could not be published: {error}"
                    );
                    failure.get_or_insert(error);
                    // The others would name a run that is not there.
                    if nth == 0 {
                        break;
                    }
                }
            }
        }
        cleanup.clear_copy();
        if published.is_none()
            && let Some(error) = failure
        {
            return Err(error.into());
        }
        let Some((run_directory, metadata)) = published else {
            let message = if execution.exit_code != 0 && served.is_empty() {
                format!(
                    "the test command exited {} before any test reported an outcome; its own output above says why, and no run was published",
                    execution.exit_code
                )
            } else {
                "the project has no JavaScript source, and no test's request reached measured server code: there was nothing to measure, and no run was published".to_owned()
            };
            let _ = update_run_state(
                &root,
                &run_id,
                RunStateStatus::Failed,
                &started_at,
                Some(message.clone()),
            );
            cleanup.mark_terminal();
            return Err(message.into());
        };
        // fault-site: javascript-run.run-javascript.finalize-published-run-2
        finalize_published_run(&root, &run_id).map_err(|error| error.to_string())?;
        cleanup.mark_terminal();
        return Ok(Finished::published(Box::new(DirectJavascriptRunResult {
            run_id,
            run_directory,
            workspace,
            exit_code: execution.exit_code,
            assertion_calls: frontend.assertion_calls,
            recovered_runs,
            metadata,
            server_runs,
            unrun_build: project.unrun_build.clone(),
            failed_tests: failed_tests(execution.exit_code, served.iter().map(ServedTest::told)),
        })));
    };
    let archive_path = root
        .join(".supercov/work")
        .join(&run_id)
        .join("evidence.raw.gz");
    let Gathered {
        mut entries,
        times,
        warnings,
        started_build,
        failed_tests,
    } = gathered;
    for warning in warnings {
        let _ = writeln!(diagnostics, "{warning}");
    }
    if let Some(support) = &support {
        entries.push(EvidenceArchiveEntry {
            path: crate::support_reach::ARCHIVE_PATH.into(),
            contents: serde_json::to_vec(support).expect("plain data serializes"),
        });
    }
    // The files the run's servers loaded and read are recorded with the
    // rest, so a change to one -- a mock's `requests.json` as much as its
    // code -- is seen, and judged by the tests that reached it.
    let (mut manifest, mut packed_sources) =
        recorded.join().unwrap_or_else(crate::threads::rethrow);
    if let Some(support) = &support
        && let Ok(mut reached) = crate::fault::or(
            "support-inputs",
            || Err("injected fault at support-inputs".to_owned()),
            || {
                crate::source_capture::capture(
                    &root,
                    "javascript",
                    support.files.keys().map(PathBuf::from),
                )
            },
        )
    {
        reached
            .files
            .retain(|file, _| !manifest.files.contains_key(file));
        manifest.files.extend(reached.manifest().files);
        reached.files.extend(source_inputs.files.clone());
        packed_sources = reached.packed_sources();
    }
    // A server's evidence is read from the copy as its run is built, below.
    if servers.is_empty() {
        cleanup.clear_copy();
    }
    // The manifest is handed to publication as archived, with the statement
    // exclusions beside it: publication decompressed the archive it had just
    // been given to find the two.
    let (raw, mut archived) = crate::lifecycle::archive_entries(entries, manifest, &archive_path)?;
    archived.packed_sources = Some(packed_sources);
    let evidence_publication_ms = elapsed_ms(publication_started);
    let timings = RunTimings {
        initialization_ms: rounded_millisecond(initialization_ms),
        workspace_preparation_ms: rounded_millisecond(workspace_preparation_ms),
        adapter_setup_ms: rounded_millisecond(adapter_setup_ms),
        instrumented_build_ms: 0.0,
        test_command_ms: rounded_millisecond(test_command_ms),
        evidence_publication_ms: rounded_millisecond(evidence_publication_ms),
    };
    let metadata = RunMetadata {
        id: run_id.clone(),
        started_at: started_at.clone(),
        duration_ms: rounded_millisecond(elapsed_ms(total_started)),
        command: request.command.clone(),
        test_exit_code: Some(execution.exit_code),
        integrity,
        raw_evidence: RawEvidenceMetadata {
            schema_version: raw.schema_version,
            format: raw.format.into(),
            file: raw.file.into(),
            files: raw.files,
            uncompressed_bytes: raw.uncompressed_bytes,
            compressed_bytes: raw.compressed_bytes,
        },
        isolated_build: Some(true),
        instrumented_build_cache: None,
        timings: Some(timings),
        merged: None,
        parents: None,
        source_roots: source_roots.clone(),
        copy: Some(cleanup.lock().copy()),
        merged_across: None,
        recorded_by: None,
        companions: None,
        supersedes: None,
        measured_as: None,
        metrics: None,
    };
    // Each server's run beside the browser run, under an id of its own that
    // sorts after it: `runs latest` stays the browser run. Published first,
    // so the browser run names the ones that were.
    let mut server_runs = Vec::new();
    let mut companions = Vec::new();
    for server in servers {
        let id = companion_run_id(&run_id, server_runs.len() + 1);
        let language = server.language();
        let server_metadata = RunMetadata {
            id: id.clone(),
            companions: Some(vec![crate::run_store::CompanionRun {
                id: run_id.clone(),
                language: "JavaScript".into(),
                role: "browser".into(),
            }]),
            ..metadata.clone()
        };
        let published = server
            .build_run(&root, &run_id, &metadata, &served, diagnostics)
            .and_then(|prepared| {
                prepared
                    .map(|publish| publish(server_metadata, diagnostics))
                    .transpose()
            });
        match published {
            Ok(Some((directory, _))) => {
                // fault-site: javascript-run.run-javascript.finalize-published-run-3
                finalize_published_run(&root, &id).map_err(|error| error.to_string())?;
                server_runs.push((language.to_owned(), directory));
                companions.push(crate::run_store::CompanionRun {
                    id,
                    language: language.into(),
                    role: "server".into(),
                });
            }
            Ok(None) => {}
            // The browser run stands on its own.
            Err(error) => {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] the {language} server's run could not be published: {error}"
                );
            }
        }
    }
    cleanup.clear_copy();
    let metadata = RunMetadata {
        companions: (!companions.is_empty()).then_some(companions),
        ..metadata
    };
    let run_directory = archived
        .publish(&root, &metadata, &archive_path)
        .map_err(|error| error.to_string())?;
    crate::run_store::write_outside_loads(&run_directory, &outside);
    crate::source_manifest::write_times(&run_directory, &times);
    // The run is there from now on. What says that it is under way goes with
    // the rest of its work: a later run, finding both, does the same.
    // fault-site: javascript-run.run-javascript.finalize-published-run-4
    finalize_published_run(&root, &run_id).map_err(|error| error.to_string())?;
    cleanup.mark_terminal();
    Ok(Finished::published(Box::new(DirectJavascriptRunResult {
        run_id,
        run_directory,
        workspace,
        exit_code: execution.exit_code,
        assertion_calls: frontend.assertion_calls,
        recovered_runs,
        metadata,
        server_runs,
        // A command that started a build was not short of one.
        unrun_build: if started_build {
            Vec::new()
        } else {
            project.unrun_build.clone()
        },
        failed_tests,
    })))
}

/// Where JavaScript builds write their output: none is source, and the copy
/// a command runs in starts without them.
pub(crate) const BUILD_OUTPUTS: &[&str] = &[
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    "build",
    "dist",
    "out",
];

/// The build output folders of this checkout that hold what the copy's do
/// not: one git has something of is there with that alone.
fn missing_build_output(root: &Path, workspace: &Path) -> Vec<&'static str> {
    let lacks = |folder: &str| {
        // fault-site: javascript-run.missing-build-output
        let entries = crate::fault_fs::read_dir(root.join(folder))
            .into_iter()
            .flatten();
        let copy = workspace.join(folder);
        !copy.exists()
            || entries
                .flatten()
                .any(|entry| !copy.join(entry.file_name()).exists())
    };
    BUILD_OUTPUTS
        .iter()
        .copied()
        .filter(|folder| root.join(folder).is_dir() && lacks(folder))
        .collect()
}

fn missing_build_output_note(
    missing: &[&str],
    workspace: &Path,
    build: &[String],
    command: &[String],
) -> String {
    let folders = missing
        .iter()
        .map(|folder| {
            let part = workspace.join(folder).exists();
            format!("{}`{folder}/`", if part { "part of " } else { "" })
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[supercov] the copy the command runs in starts without {folders}, which this checkout has, and the command does not run `{}`: if the tests need that output, stop and measure `{}` instead",
        shell_words(build),
        build_first(missing, build, command)
    )
}

/// The build output folders this checkout holds, which the copy a command
/// runs in starts without.
pub fn build_output_here(root: &Path) -> Vec<&'static str> {
    BUILD_OUTPUTS
        .iter()
        .copied()
        .filter(|folder| root.join(folder).is_dir())
        .collect()
}

/// The command to measure where a suite needs a build the command does not
/// run: `supercov -- sh -c "mkdir -p dist && npm run build && <command>"`.
/// The folders are made first, as this checkout has them: a build that
/// begins by removing its output (`rm -r dist`) fails in a copy without it.
pub fn build_first(folders: &[&str], build: &[String], command: &[String]) -> String {
    let make = if folders.is_empty() {
        String::new()
    } else {
        format!("mkdir -p {} && ", folders.join(" "))
    };
    let script = format!("{make}{} && {}", shell_words(build), shell_words(command));
    format!(
        "supercov -- sh -c \"{}\"",
        script
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`")
    )
}

/// A command as a shell takes it back: each word quoted where it needs to
/// be, so a line that shows it can be run as it reads.
pub fn shell_words(command: &[String]) -> String {
    command
        .iter()
        .map(|word| {
            if !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
            {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The id of the `nth` run published beside `run_id` from the same command:
/// a public id `nth` below it when `run_id` is one, since runs that started
/// together are listed by id, highest first.
/// The files the tests' processes noted in `notes` as asked for by their
/// path and missing from the copy at `workspace`, that the project at `root`
/// has: as paths in the project, each once.
fn left_out_loads(root: &Path, workspace: &Path, notes: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(notes) else {
        return Vec::new();
    };
    let copies = [
        workspace.to_owned(),
        crate::workspace::canonicalize_simplified(workspace).unwrap_or_default(),
    ];
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|note| note["missing"].as_str().map(PathBuf::from))
        .filter_map(|file| {
            copies
                .iter()
                .find_map(|copy| file.strip_prefix(copy).ok().map(Path::to_owned))
        })
        .filter(|relative| root.join(relative).is_file() && !workspace.join(relative).exists())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The files of the checkout at `root` the tests' processes noted in `notes`
/// as loaded by the checkout's own path, outside the copy, which had no such
/// file: each with the sources of the run its source map names, and those of
/// them changed since it was built.
fn loaded_outside(
    root: &Path,
    notes: &Path,
    sources: &[String],
) -> Vec<crate::run_store::OutsideLoad> {
    let Ok(text) = std::fs::read_to_string(notes) else {
        return Vec::new();
    };
    let roots = [
        root.to_owned(),
        crate::workspace::canonicalize_simplified(root).unwrap_or_default(),
    ];
    let measured = sources
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|note| note["outside"].as_str().map(PathBuf::from))
        .filter_map(|file| {
            roots
                .iter()
                .find_map(|root| file.strip_prefix(root).ok().map(Path::to_owned))
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|relative| {
            let built = root.join(&relative);
            let mapped = mapped_sources(&built, &roots)
                .into_iter()
                .filter(|source| measured.contains(source.as_str()))
                .collect::<Vec<_>>();
            let modified = |path: &Path| {
                std::fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .ok()
            };
            let built_at = modified(&built);
            // Changed a second or more after the build: files copied or
            // checked out together differ by less.
            let older_than = mapped
                .iter()
                .filter(|source| {
                    built_at.is_some_and(|built_at| {
                        modified(&root.join(source.as_str())).is_some_and(|at| {
                            at.duration_since(built_at)
                                .is_ok_and(|later| later >= std::time::Duration::from_secs(1))
                        })
                    })
                })
                .cloned()
                .collect();
            crate::run_store::OutsideLoad {
                built: relative.to_string_lossy().replace('\\', "/"),
                sources: mapped,
                older_than,
            }
        })
        .collect()
}

/// The sources the source map of the built file at `built` names, as paths
/// in the checkout whose spellings are `roots`: the map its last line names,
/// a file beside it as tsc writes one, or inline.
fn mapped_sources(built: &Path, roots: &[PathBuf]) -> Vec<String> {
    use base64::Engine as _;
    const DIRECTIVE: &str = "//# sourceMappingURL=";
    const INLINE: &str = "data:application/json;base64,";
    let directory = built.parent().unwrap_or(built);
    let map = std::fs::read_to_string(built)
        .ok()
        .and_then(|code| {
            let named = code[code.rfind(DIRECTIVE)? + DIRECTIVE.len()..].trim();
            match named.strip_prefix(INLINE) {
                Some(inline) => base64::engine::general_purpose::STANDARD
                    .decode(inline)
                    .ok(),
                None => std::fs::read(directory.join(named)).ok(),
            }
        })
        .and_then(|map| serde_json::from_slice::<serde_json::Value>(&map).ok())
        .unwrap_or_default();
    let source_root = map["sourceRoot"].as_str().unwrap_or_default();
    map["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter_map(|source| {
            crate::workspace::lexical_normalize(&directory.join(source_root).join(source))
        })
        .filter_map(|path| {
            roots.iter().find_map(|root| {
                path.strip_prefix(root)
                    .ok()
                    .map(|relative| relative.to_string_lossy().replace('\\', "/"))
            })
        })
        .collect()
}

/// Containers that took the run's settings and sent nothing back: a boundary
/// the run could not see past, not a suite that ran nothing. Tests `docker
/// exec` started that reported none, and a container that served -- one the
/// tests talk to -- whose runtime never marked that it could write its
/// evidence: on 2026-11-05 a server in a read-only mount crashed at its first
/// probe, every test failed, and the run said nothing of it. A server in
/// another language writes a run of its own and leaves no mark: such a run
/// is read there.
#[cfg(unix)]
fn nothing_came_back(
    containers: &crate::docker_proxy::Journal,
    other_servers: bool,
    entries: &[EvidenceArchiveEntry],
) -> Vec<String> {
    // The stand-in result made for a run that recorded no test.
    let no_test = entries
        .iter()
        .any(|entry| entry.path == "results/command/mcdc.json");
    let mut warnings = Vec::new();
    if !containers.execs.is_empty() && no_test {
        warnings.push(format!(
            "[supercov] warning: no test came back from {}, which ran with the run's settings: its tests are missing from this run, not passed or failed.",
            crate::run_merge::listed(&containers.execs)
        ));
    }
    if !containers.silent.is_empty() && !other_servers {
        warnings.push(format!(
            "[supercov] warning: no coverage came back from {}, which ran with the run's settings: what ran there is missing from this run, not zero. A container writes it into the copy's .supercov, mounted into it; one that stopped at its first probe, or could not write there, records nothing.",
            crate::run_merge::listed(&containers.silent)
        ));
    }
    warnings
}

/// What the launch observer noted of a child a crash signal ended.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrashedChild {
    signal: String,
    command: serde_json::Value,
    ran_ms: u64,
}

/// Processes a crash signal ended. Such a process says nothing itself: on
/// 2026-11-06 a backend that died right after it listened read as one that
/// never became ready, and a Playwright worker as one that "exited
/// unexpectedly".
fn crashed(entries: &[EvidenceArchiveEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.path.starts_with("execution."))
        .flat_map(|entry| entry.contents.split(|byte| *byte == b'\n'))
        .filter_map(|line| serde_json::from_slice::<CrashedChild>(line).ok())
        .map(|child| {
            format!(
                "[supercov] warning: {} crashed with {} {:.1} s after it started: a crash in Node or native code. A server that dies so reads as one that never answered.",
                child.command.as_str().unwrap_or("a process the run started"),
                child.signal,
                child.ran_ms as f64 / 1000.0
            )
        })
        .collect()
}

/// Whether the command builds: a word of it, or of a `package.json` script
/// it runs, directly or through other scripts, is a build (`build`,
/// `build:web`, `turbo run build`, `tsc --build`).
fn command_builds(command: &[String], workspace: &Path) -> bool {
    builds(
        &command.join(" "),
        &package_scripts(workspace),
        &mut std::collections::BTreeSet::new(),
    )
}

/// The `scripts` of the project's `package.json`, or none.
fn package_scripts(workspace: &Path) -> serde_json::Value {
    std::fs::read_to_string(workspace.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|package| package.get("scripts").cloned())
        .unwrap_or_default()
}

/// What the launch observer noted of a child the command started.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchedChild {
    event: String,
    command: serde_json::Value,
    #[serde(default)]
    code: Option<i64>,
}

/// The builds the command started itself, which its words need not name:
/// a test harness can run `npm run build` from its own code,
/// and a run whose build failed was told to put `npm run build` in the
/// command. Whether one started, and each that exited non-zero.
fn started_builds(entries: &[EvidenceArchiveEntry], workspace: &Path) -> (bool, Vec<String>) {
    let scripts = package_scripts(workspace);
    let mut started = false;
    let mut failed = Vec::new();
    for child in entries
        .iter()
        .filter(|entry| entry.path.starts_with("execution."))
        .flat_map(|entry| entry.contents.split(|byte| *byte == b'\n'))
        .filter_map(|line| serde_json::from_slice::<LaunchedChild>(line).ok())
    {
        let Some(command) = child.command.as_str() else {
            continue;
        };
        if !builds(command, &scripts, &mut std::collections::BTreeSet::new()) {
            continue;
        }
        started = true;
        if let (true, Some(code)) = (child.event == "child-exit", child.code) {
            failed.push(format!(
                "[supercov] the build the command started, `{command}`, exited {code}: its output above says why."
            ));
        }
    }
    (started, failed)
}

/// Whether `text` builds, through the scripts it names that `seen` has not.
fn builds(
    text: &str,
    scripts: &serde_json::Value,
    seen: &mut std::collections::BTreeSet<String>,
) -> bool {
    text.split(|c: char| c.is_whitespace() || "&|;()\"'".contains(c))
        .any(|word| {
            if crate::project_discovery::names_a_build(word) {
                return true;
            }
            // Flags such as node --test do not invoke the package's test
            // script. That script may rebuild the files these jobs read.
            match scripts.get(word).and_then(serde_json::Value::as_str) {
                Some(script) if seen.insert(word.to_owned()) => builds(script, scripts, seen),
                _ => false,
            }
        })
}

fn companion_run_id(run_id: &str, nth: usize) -> String {
    match run_id
        .strip_prefix("run_")
        .filter(|hex| hex.len() == 16)
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
    {
        Some(number) => format!("run_{:016x}", number.wrapping_sub(nth as u64)),
        None => format!("{run_id}-server-{nth}"),
    }
}

/// The relay the suite's Docker clients reach the daemon through
/// (docker_proxy.rs). It gives each container whose image holds the copy's
/// code the run's settings and Supercov's directory, mounted at its path: a
/// Go or Java server's windows and a Node server's evidence are written where
/// the run reads them. None when the daemon is not a local socket.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn start_docker_relay(
    root: &Path,
    workspace: &Path,
    docker_state: &Path,
    preload: &Path,
    servers: &[Server],
    upstream: PathBuf,
    environment: &BTreeMap<String, String>,
    overrides: &mut BTreeMap<String, String>,
    diagnostics: &mut dyn std::io::Write,
) -> Option<crate::docker_proxy::DockerProxy> {
    let mut names = overrides
        .keys()
        .filter(|name| name.starts_with("SUPERCOV_"))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    names.extend(
        servers
            .iter()
            .flat_map(|server| server.environment().into_keys()),
    );
    let settings = crate::docker_proxy::ProxySettings {
        copy: workspace.to_owned(),
        mount: root.join(".supercov"),
        // Each package in the copy's node_modules links to the project's.
        links: root
            .join("node_modules")
            .canonicalize()
            .into_iter()
            .filter(|modules| modules.is_dir())
            .collect(),
        // Each server's settings went into the overrides as it was prepared.
        environment: overrides
            .iter()
            .filter(|(name, _)| names.contains(*name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        // A test runner `docker exec` starts where the copy is mounted runs
        // as the command would: under the preload, with the generated
        // configurations. The shell's own `PATH` and options are this
        // machine's, not the container's.
        exec_environment: overrides
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "PATH" | "BUN_OPTIONS"))
            .map(|(name, value)| {
                let value = if name == "NODE_OPTIONS" {
                    own_node_options(preload)
                } else {
                    value.clone()
                };
                (name.clone(), value)
            })
            .collect(),
        fingerprint: servers
            .iter()
            .map(Server::source_fingerprint)
            .collect::<Vec<_>>()
            .join(","),
        registry: root.join(".supercov/cache/docker-images.json"),
        state: docker_state.join("containers.jsonl"),
    };
    match crate::docker_proxy::socket_path(docker_state)
        .and_then(|socket| crate::docker_proxy::DockerProxy::start(&socket, &upstream, settings))
    {
        Ok(proxy) => {
            overrides.extend(proxy.environment(environment));
            Some(proxy)
        }
        Err(error) => {
            let _ = writeln!(
                diagnostics,
                "[supercov] containers the tests start are not measured: the Docker relay could not start ({error})"
            );
            None
        }
    }
}

/// A server in another language a browser suite may start.
enum Server {
    Python(crate::python_run::PythonServer),
    Ruby(crate::ruby_run::RubyServer),
    Go(crate::go_run::GoServer),
    Jvm(crate::jvm_run::JvmServer),
    RustWorker(crate::rust_worker::RustWorkerServer),
    RustWasm(crate::rust_wasm::RustWasmServer),
}

impl Server {
    fn language(&self) -> &'static str {
        match self {
            Self::Python(_) => "Python",
            Self::Ruby(_) => "Ruby",
            Self::Go(_) => "Go",
            Self::Jvm(_) => "Java/Kotlin",
            Self::RustWorker(_) => "Rust Worker",
            Self::RustWasm(_) => "Rust wasm",
        }
    }

    fn source_files(&self) -> usize {
        match self {
            Self::Python(server) => server.source_files(),
            Self::Ruby(server) => server.source_files(),
            Self::Go(server) => server.source_files(),
            Self::Jvm(server) => server.source_files(),
            Self::RustWorker(server) => server.source_files(),
            Self::RustWasm(server) => server.source_files(),
        }
    }

    /// The source this server was instrumented from: an image built from an
    /// earlier copy holds probes placed in other source.
    #[cfg(unix)]
    fn source_fingerprint(&self) -> String {
        match self {
            Self::Python(server) => server.source_fingerprint(),
            Self::Ruby(server) => server.source_fingerprint(),
            Self::Go(server) => server.source_fingerprint(),
            Self::Jvm(server) => server.source_fingerprint(),
            Self::RustWorker(server) => server.source_fingerprint(),
            Self::RustWasm(server) => server.source_fingerprint(),
        }
    }

    fn environment(&self) -> BTreeMap<String, String> {
        match self {
            Self::Python(server) => server.environment(),
            Self::Ruby(server) => server.environment(),
            Self::Go(server) => server.environment(),
            Self::Jvm(server) => server.environment(),
            Self::RustWorker(server) => server.environment(),
            Self::RustWasm(server) => server.environment(),
        }
    }

    /// Read what the tests left before the run archives and removes it:
    /// only a wasm crate's server reads it later.
    fn read_evidence(&mut self, evidence_run_id: &str) {
        if let Self::RustWasm(server) = self {
            server.read_evidence(evidence_run_id);
        }
    }

    /// The server's run, built and waiting for the metadata it is published
    /// under, when it has one.
    fn build_run<'a>(
        self,
        root: &'a Path,
        evidence_run_id: &str,
        run: &RunMetadata,
        served: &[crate::served_tests::ServedTest],
        diagnostics: &mut dyn std::io::Write,
    ) -> Result<Option<crate::served_tests::PreparedRun<'a>>, String> {
        match self {
            Self::Python(server) => {
                server.build_run(root, evidence_run_id, run, served, diagnostics)
            }
            Self::Ruby(server) => server.build_run(root, evidence_run_id, run, served, diagnostics),
            Self::Go(server) => server.build_run(root, evidence_run_id, run, served, diagnostics),
            Self::Jvm(server) => server.build_run(root, evidence_run_id, run, served, diagnostics),
            Self::RustWorker(server) => {
                server.build_run(root, evidence_run_id, run, served, diagnostics)
            }
            Self::RustWasm(server) => {
                server.build_run(root, evidence_run_id, run, served, diagnostics)
            }
        }
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    // A server's run published beside a browser run sorts after it, so
    // `runs latest` stays the browser run; and is the same each time.
    #[test]
    fn a_companion_run_id_is_public_and_sorts_after_its_run() {
        for run in [
            "run_0123456789abcdef",
            "run_ffffffffffffffff",
            "run_8000000000000000",
        ] {
            let companion = companion_run_id(run, 1);
            assert_eq!(companion.len(), 20);
            assert!(companion.starts_with("run_"));
            assert!(companion.as_str() < run, "{companion} >= {run}");
            assert_eq!(companion, companion_run_id(run, 1));
            assert!(companion_run_id(run, 2) < companion);
        }
        assert_eq!(companion_run_id("rust-1", 1), "rust-1-server-1");
    }

    fn result(runner: &str, runtime: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "testId": "t1",
            "test": "adds",
            "retry": 0,
            "provenance": { "runner": runner, "kind": "unit", "source": "runner" },
            "runtime": runtime,
        })
    }

    // A worker matters only to a result that observed something in it.
    #[test]
    fn a_result_that_observed_nothing_needs_no_worker() {
        let model = |runtime| {
            let checked = serde_json::from_value(result("vitest", runtime)).unwrap();
            javascript_runner_declaration("vitest".into(), &[&checked]).execution_model
        };
        assert_eq!(
            model(serde_json::json!([{}])),
            ExecutionModel::ParallelContextPropagated
        );
        assert_eq!(
            model(serde_json::json!([{ "events": [{
                "type": "hit", "id": "p1", "timestampMs": 1, "environment": "node"
            }] }])),
            ExecutionModel::ParallelUnattributed
        );
    }

    #[test]
    fn results_are_read_from_every_place_a_runner_writes_them() {
        let encoded = |runner| serde_json::to_vec(&result(runner, serde_json::json!([]))).unwrap();
        let mut lines = encoded("jest");
        lines.push(b'\n');
        let entries = vec![
            EvidenceArchiveEntry {
                path: "mcdc.json".into(),
                contents: encoded("node:test"),
            },
            EvidenceArchiveEntry {
                path: "mcdc.jsonl".into(),
                contents: lines,
            },
            // Not a record of server work.
            EvidenceArchiveEntry {
                path: "server/background/notes.txt".into(),
                contents: b"x".to_vec(),
            },
        ];
        let limitations = ["a-source-not-parsed".to_owned()];
        let (entries, _) = javascript_archive_entries(entries, &limitations, "run_1", 0).unwrap();
        let declaration: supercov_contracts::FrontendRunDeclaration = serde_json::from_slice(
            &entries
                .iter()
                .find(|entry| entry.path == "frontend.json")
                .unwrap()
                .contents,
        )
        .unwrap();
        assert_eq!(
            declaration
                .runners
                .iter()
                .map(|runner| runner.runner.as_str())
                .collect::<Vec<_>>(),
            ["jest", "node:test"]
        );
        assert_eq!(declaration.structural_limitations, limitations);
    }

    #[test]
    fn nested_npm_drops_only_pnpm_derived_environment_aliases() {
        let mut environment = BTreeMap::from([
            ("npm_config_auto_install_peers".into(), "true".into()),
            ("NPM_CONFIG_SHAMEFULLY_HOIST".into(), "true".into()),
            (
                "npm_config_registry".into(),
                "https://registry.npmjs.org".into(),
            ),
            ("USER_VALUE".into(), "kept".into()),
        ]);
        remove_derived_pnpm_config(&mut environment);
        assert_eq!(
            environment,
            BTreeMap::from([
                ("USER_VALUE".into(), "kept".into()),
                (
                    "npm_config_registry".into(),
                    "https://registry.npmjs.org".into()
                ),
            ])
        );
    }
}

#[cfg(test)]
mod tests {

    /// A `NODE_OPTIONS` value reaches Node as it was: quoted where it has a
    /// space, with what Node reads as escapes inside quotes escaped.
    #[test]
    fn a_node_options_value_reaches_node_whole() {
        // Node's own reading of one quoted value: `"` toggles quoting and,
        // inside quotes, `\` takes the next character as it is.
        fn as_node_reads(options: &str) -> String {
            let (mut read, mut quoted, mut chars) = (String::new(), false, options.chars());
            while let Some(c) = chars.next() {
                match c {
                    '\\' if quoted => read.extend(chars.next()),
                    '"' => quoted = !quoted,
                    _ => read.push(c),
                }
            }
            read
        }
        for value in [
            r"C:\Users\runner admin\AppData\Local\Temp\a b\.supercov\node_modules\v8CoverageHook.cjs",
            "/tmp/a b/.supercov/node_modules/v8CoverageHook.cjs",
            r#"/tmp/a "b"/hook.cjs"#,
        ] {
            let option = node_option_value(value);
            assert!(option.starts_with('"') && option.ends_with('"'), "{option}");
            assert_eq!(as_node_reads(&option), value);
        }
        // Without a space nothing is quoted, and a backslash outside quotes is
        // Node's as it is.
        let plain = r"C:\Users\runner\hook.cjs";
        assert_eq!(node_option_value(plain), plain);
        // The hook's path, joined by this platform's separator, reaches Node
        // whole.
        let preload = Path::new("/a b/.supercov/node_modules/register.mjs");
        let options = own_node_options(preload);
        let (_, require) = options.split_once(" --require=").unwrap();
        assert_eq!(
            as_node_reads(require),
            preload
                .with_file_name("v8CoverageHook.cjs")
                .display()
                .to_string()
        );
    }

    /// The hint for a build the command does not run makes the folders the
    /// checkout has first, and reads back as the shell would take it.
    #[test]
    fn a_build_hint_runs_as_it_reads() {
        let words = |text: &[&str]| text.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            build_first(
                &["dist"],
                &words(&["npm", "run", "build"]),
                &words(&["npx", "vitest", "run"])
            ),
            "supercov -- sh -c \"mkdir -p dist && npm run build && npx vitest run\""
        );
        assert_eq!(
            build_first(
                &[],
                &words(&["yarn", "build"]),
                &words(&["sh", "-c", "echo \"$HOME\" `x` \\ it's"])
            ),
            "supercov -- sh -c \"yarn build && sh -c 'echo \\\"\\$HOME\\\" \\`x\\` \\\\ it'\\\\''s'\""
        );
        assert_eq!(shell_words(&words(&["a", "", "b c"])), "a '' 'b c'");
        let root = std::env::temp_dir().join(format!("supercov-build-here-{}", std::process::id()));
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("build"), "a file").unwrap();
        assert_eq!(build_output_here(&root), ["dist"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_interrupted_run_says_by_what() {
        let interrupted = DirectJavascriptRunError::Interrupted {
            signal: crate::process_supervision::ForwardedSignal::Sigterm,
            exit_code: 143,
            timings: RunTimings {
                initialization_ms: 0.0,
                workspace_preparation_ms: 0.0,
                adapter_setup_ms: 0.0,
                instrumented_build_ms: 0.0,
                test_command_ms: 0.0,
                evidence_publication_ms: 0.0,
            },
            total_ms: 0.0,
        };
        assert_eq!(interrupted.to_string(), "interrupted by SIGTERM");
    }

    use super::*;
    use crate::coverage_report::{ExecutionScope, RuntimeSnapshot, TestProvenance};

    /// A strong pass needs its plan, and a run asked for publishes one: each
    /// refuses the other's request before running anything, and a strong
    /// pass with no command runs none.
    #[test]
    fn a_strong_pass_and_a_run_each_refuse_the_other_s_request() {
        let request = |command: &[&str], strong: bool| DirectJavascriptRunRequest {
            root: PathBuf::from("/nonexistent"),
            command: command.iter().map(|part| (*part).to_owned()).collect(),
            run_id: None,
            started_at: None,
            watchdog_program: None,
            strong: strong.then(|| StrongRun {
                plan: PathBuf::from("/nonexistent/plan.json"),
                results: PathBuf::from("/nonexistent/results.jsonl"),
            }),
        };
        let failed = |result: Result<(), DirectJavascriptRunError>| match result {
            Err(DirectJavascriptRunError::Failed(message)) => message,
            other => panic!("{:?}", other.map_err(|error| error.to_string())),
        };
        assert_eq!(
            failed(run_strong_javascript(&request(&["true"], false), &mut Vec::new()).map(drop)),
            "a strong pass needs its plan"
        );
        assert_eq!(
            failed(run_direct_javascript(&request(&["true"], true), &mut Vec::new()).map(drop)),
            "a strong pass ran where a run was asked for"
        );
        assert_eq!(
            failed(run_strong_javascript(&request(&[], true), &mut Vec::new()).map(drop)),
            "test command must not be empty"
        );
    }

    /// A strong pass starts the command itself, or the jobs driver before
    /// it where a mutant's candidate ran under a job runner, on Bun where
    /// the command is Bun's.
    #[test]
    fn a_strong_pass_starts_the_jobs_driver_for_a_job_runner_s_candidates() {
        let directory = std::env::temp_dir().join(format!(
            "supercov-strong-command-{}-{}",
            std::process::id(),
            now_nonce()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let strong = StrongRun {
            plan: directory.join("plan.json"),
            results: directory.join("results.jsonl"),
        };
        let workspace = Path::new("/copy");
        let command = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        let driver = workspace
            .join(".supercov/node_modules/strongJobs.mjs")
            .display()
            .to_string();
        // No plan to read: the command.
        assert_eq!(
            strong_command(&strong, &command(&["npx", "jest"]), workspace),
            command(&["npx", "jest"])
        );
        let plan = |runner: &str| {
            serde_json::json!({
                "tests": [{"runner": runner}],
                "mutants": [
                    {"candidates": [{"test": 0}, {"test": 9}]},
                    {"decided": "survived", "candidates": [{"test": 0}]}
                ]
            })
        };
        std::fs::write(&strong.plan, plan("jest").to_string()).unwrap();
        assert_eq!(
            strong_command(&strong, &command(&["npx", "jest"]), workspace),
            command(&["node", &driver, "--", "npx", "jest"])
        );
        assert_eq!(
            strong_command(&strong, &command(&["/usr/bin/bun", "test"]), workspace),
            command(&["/usr/bin/bun", &driver, "--", "/usr/bin/bun", "test"])
        );
        // A shell command that builds and then tests: its build once, its
        // tests' steps in each job.
        let build = |words: &[&str]| format!("--build={}", serde_json::json!(words));
        assert_eq!(
            strong_command(
                &strong,
                &command(&[
                    "sh",
                    "-c",
                    "npm run build:types && npx tsc --build && npx jest --ci"
                ]),
                workspace
            ),
            command(&[
                "node",
                &driver,
                &build(&["sh", "-c", "npm run build:types && npx tsc --build"]),
                "--",
                "sh",
                "-c",
                "npx jest --ci"
            ])
        );
        // Vitest drives itself from within the command.
        std::fs::write(&strong.plan, plan("vitest").to_string()).unwrap();
        assert_eq!(
            strong_command(&strong, &command(&["npx", "vitest"]), workspace),
            command(&["npx", "vitest"])
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// A script is split into its `&&` steps only where nothing else a
    /// shell reads between commands is outside quotes.
    #[test]
    fn a_script_s_steps_are_its_chain_of_ands() {
        let steps = |script: &str| and_steps(script);
        let owned = |words: &[&str]| Some(words.iter().map(|word| (*word).to_owned()).collect());
        assert_eq!(
            steps("npm run build && node --test 'tests/**/*.test.ts'"),
            owned(&["npm run build", "node --test 'tests/**/*.test.ts'"])
        );
        // Quoted or escaped, what a shell would read is only text.
        assert_eq!(
            steps(r#"a "x && y; z|w" && b 'p && q (r)' && c \&\& d"#),
            owned(&["a \"x && y; z|w\"", "b 'p && q (r)'", r"c \&\& d"])
        );
        assert_eq!(steps("a\\ b && c"), owned(&["a\\ b", "c"]));
        // A quote of the other kind, a backslash in single quotes and a `$`
        // that starts no substitution are text.
        assert_eq!(
            steps(r#"a "it's" && b 'say "hi" \' && c $HOME"#),
            owned(&[r#"a "it's""#, r#"b 'say "hi" \'"#, "c $HOME"])
        );
        for other in [
            "",
            "only one",
            "a && b || c",
            "a | b && c",
            "a; b && c",
            "a & b && c",
            "(a) && b",
            "a &&\nb",
            "a &&\r\nb",
            "a $(b) && c",
            "a \"$(b)\" && c",
            "a `b` && c",
            "a && && b",
            "a && ",
            "a 'b && c",
            "a \"b && c",
            "a && b \\",
        ] {
            assert_eq!(steps(other), None, "{other}");
        }
        // In single quotes `$(` and a backquote are text.
        assert_eq!(steps("a '$(b) `c`' && d"), owned(&["a '$(b) `c`'", "d"]));
    }

    /// A command that builds and then tests is `sh -c` (or another shell's)
    /// with a script whose build's steps come first and whose last steps
    /// are not a build; any other command stays whole.
    #[test]
    fn a_command_builds_and_then_tests_only_as_a_shell_s_chain_of_ands() {
        let root = std::env::temp_dir().join(format!(
            "supercov-build-then-test-{}-{}",
            std::process::id(),
            now_nonce()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts": {"build": "tsc -p tsconfig.build.json", "test": "node --test"}}"#,
        )
        .unwrap();
        let split = |words: &[&str]| {
            build_then_test(
                &words
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
                &root,
            )
        };
        let parts = |shell: &str, build: &str, tests: &str| {
            Some((shell.to_owned(), build.to_owned(), tests.to_owned()))
        };
        assert_eq!(
            split(&[
                "sh",
                "-c",
                "npm run build && node --test 'tests/**/*.test.ts'"
            ]),
            parts("sh", "npm run build", "node --test 'tests/**/*.test.ts'")
        );
        assert_eq!(
            split(&[
                "/bin/bash",
                "-c",
                "npm run build && pnpm web:build && npm test && npx c8 report"
            ]),
            parts(
                "/bin/bash",
                "npm run build && pnpm web:build",
                "npm test && npx c8 report"
            )
        );
        for shell in ["dash", "zsh"] {
            assert!(split(&[shell, "-c", "npm run build && npm test"]).is_some());
        }
        for whole in [
            &["sh", "-c", "npm test"][..],
            &["sh", "-c", "npm test && npm run build"],
            &["sh", "-c", "npm run build && npm test && npm run build"],
            &["sh", "-c", "npm run build && npm run build"],
            &["sh", "-c", "npm run build; npm test"],
            &["sh", "-c", "npm run build && npm test", "name"],
            &["sh", "-e", "npm run build && npm test"],
            &["fish", "-c", "npm run build && npm test"],
            &["npm", "run", "build"],
            &["sh"],
            &["/"],
            &["/", "-c", "npm run build && npm test"],
            &["/bin/", "-c", "npm run build && npm test"],
        ] {
            assert_eq!(split(whole), None, "{whole:?}");
        }
    }

    /// The files a strong pass switches are those of the plan's mutants it
    /// runs; a plan that does not read, or lists no mutants, switches every
    /// file.
    #[test]
    fn a_strong_pass_switches_the_files_of_the_mutants_it_runs() {
        let root = std::env::temp_dir().join(format!(
            "supercov-strong-files-{}-{}",
            std::process::id(),
            now_nonce()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let strong = StrongRun {
            plan: root.join("plan.json"),
            results: root.join("results.jsonl"),
        };
        assert_eq!(strong.switched_files(), None);
        std::fs::write(&strong.plan, "not json").unwrap();
        assert_eq!(strong.switched_files(), None);
        std::fs::write(&strong.plan, r#"{"mutants": {}}"#).unwrap();
        assert_eq!(strong.switched_files(), None);
        std::fs::write(
            &strong.plan,
            r#"{"mutants": [
                {"file": "src/run.js"},
                {"file": "src/null.js", "decided": null},
                {"file": "src/decided.js", "decided": "survived"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            strong.switched_files(),
            Some(["src/run.js".to_owned(), "src/null.js".to_owned()].into())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Each warning of "nothing came back" decides on its own: tests a
    /// `docker exec` ran that reported none, whatever the servers did; and
    /// containers that served and never marked that they could write,
    /// whatever the tests did -- unless a server in another language, which
    /// leaves no mark, was measured too. The containers' runs are reached end to end by
    /// docker-exec-playwright.mjs.
    #[cfg(unix)]
    #[test]
    fn containers_are_said_to_have_sent_nothing_only_when_nothing_came() {
        let entry = |path: &str| EvidenceArchiveEntry {
            path: path.into(),
            contents: Vec::new(),
        };
        let journal = |execs: &[&str], served: &[&str]| crate::docker_proxy::Journal {
            execs: execs.iter().map(|name| (*name).to_owned()).collect(),
            silent: served.iter().map(|name| (*name).to_owned()).collect(),
            ..Default::default()
        };
        let none = [entry("results/command/mcdc.json")];
        let tested = [entry("results/a/mcdc.json")];
        let warned = |containers, other, entries: &[EvidenceArchiveEntry]| {
            nothing_came_back(&containers, other, entries).join("\n")
        };
        let both = warned(journal(&["tests"], &["api"]), false, &none);
        assert!(both.contains("no test came back from tests"), "{both}");
        assert!(both.contains("no coverage came back from api"), "{both}");
        assert_eq!(warned(journal(&[], &[]), false, &none), "");
        assert_eq!(warned(journal(&["tests"], &[]), false, &tested), "");
        let server = warned(journal(&["tests"], &["api"]), false, &tested);
        assert!(
            !server.contains("no test") && server.contains("from api"),
            "{server}"
        );
        assert_eq!(warned(journal(&[], &["api"]), true, &tested), "");
    }

    /// A command that builds, itself or through the scripts it runs, is not
    /// told to build: its build is what to look at.
    #[test]
    fn a_command_builds_through_its_words_or_its_scripts() {
        let root = std::env::temp_dir().join(format!(
            "supercov-js-builds-{}-{}",
            std::process::id(),
            now_nonce()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts": {"ci": "npm run prepare && npm test", "prepare": "turbo run build:web", "test": "playwright test", "loop": "npm run loop"}}"#,
        )
        .unwrap();
        let builds = |command: &[&str]| {
            command_builds(
                &command
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
                &root,
            )
        };
        assert!(builds(&[
            "sh",
            "-c",
            "npm run build && npx playwright test"
        ]));
        assert!(builds(&["npx", "tsc", "--build"]));
        assert!(builds(&["npm", "run", "ci"]));
        assert!(builds(&["pnpm", "web:build"]));
        assert!(!builds(&["npm", "test"]));
        assert!(!builds(&["npm", "run", "loop"]));
        assert!(!builds(&["node", "--test", "test/build.test.js"]));
    }

    /// A run that stops between writing its state and finishing is marked
    /// failed, in words about the run it was, and releases its lock, once
    /// what it keeps for the next one is written.
    #[test]
    fn a_run_that_stops_early_is_marked_failed_as_itself() {
        let root = std::env::temp_dir().join(format!(
            "supercov-js-cleanup-{}-{}",
            std::process::id(),
            now_nonce()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        let started_at = "2026-01-01T00:00:00.000Z".to_owned();
        let lock = ProjectLock::acquire(&root, "run-early", &started_at).unwrap();
        let kept = root.join("kept");
        let keeping = {
            let kept = kept.clone();
            crate::threads::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                std::fs::write(kept, "").unwrap();
            })
        };
        let mut cleanup = RunCleanup {
            keeping: vec![keeping],
            recording: None,
            clearing: None,
            root: root.to_path_buf(),
            run_id: "run-early".into(),
            started_at,
            lock,
            workspace: None,
            state_written: false,
            terminal_recorded: false,
        };
        let state = || -> serde_json::Value {
            let state = std::fs::read(root.join(".supercov/work/run-early/state.json")).unwrap();
            serde_json::from_slice(&state).unwrap()
        };
        cleanup.record(Path::new("copy"));
        cleanup.recorded().unwrap();
        assert_eq!(state()["status"], "testing");
        assert_eq!(state()["workspace"], "copy");
        // One still being recorded is recorded first.
        cleanup.record(Path::new("copy"));
        drop(cleanup);
        assert!(kept.exists());
        assert_eq!(state()["error"], "the run stopped before it finished");
        assert_eq!(state()["status"], "failed");
        // The lock went with it: another run can take the store.
        ProjectLock::acquire(&root, "run-next", "2026-01-01T00:00:01.000Z")
            .unwrap()
            .release()
            .unwrap();
    }

    fn result(
        test_id: Option<&str>,
        retry: Option<usize>,
        scope: Option<(&str, &str, usize)>,
        observed: bool,
    ) -> RawTestResult {
        RawTestResult {
            duration_ms: None,
            span: None,
            test_id: test_id.map(str::to_owned),
            scope: scope.map(|(worker, test, retry)| ExecutionScope {
                version: 1,
                run_id: "run".into(),
                worker_id: worker.into(),
                test_id: test.into(),
                test_key: test.into(),
                retry,
                attempt_id: format!("{test}:{retry}"),
            }),
            test: "t".into(),
            test_file: None,
            title: None,
            retry,
            status: Some("passed".into()),
            expected_status: None,
            flaky: false,
            provenance: TestProvenance {
                runner: "vitest".into(),
                kind: "unit".into(),
                project: None,
                source: "runner-default".into(),
                tags: Vec::new(),
            },
            role: "test".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: vec![],
            runtime: if observed {
                vec![RuntimeSnapshot {
                    decisions: vec![],
                    hits: vec!["h".into()].into(),
                    events: vec![],
                    logicals: vec![],
                    ..Default::default()
                }]
            } else {
                vec![]
            },
            browser: vec![],
            server: vec![],
        }
    }

    /// A runner is exact only where every result names its test, worker
    /// and retry the way its scope does; any one missing or disagreeing
    /// makes it unattributed, with a limitation for each kind.
    #[test]
    fn a_runner_is_exact_only_when_every_result_says_who_ran_it() {
        let exact = result(Some("a"), Some(0), Some(("w1", "a", 0)), true);
        let declared = |results: &[RawTestResult]| {
            let results: Vec<CheckedTestResult> =
                serde_json::from_slice(&serde_json::to_vec(results).unwrap()).unwrap();
            javascript_runner_declaration("vitest".into(), &results.iter().collect::<Vec<_>>())
        };
        let good = declared(std::slice::from_ref(&exact));
        assert_eq!(
            good.execution_model,
            ExecutionModel::ParallelContextPropagated
        );
        assert!(good.limitations.is_empty());
        // Nothing observed needs no worker.
        assert_eq!(
            declared(&[result(Some("a"), Some(0), None, false)]).execution_model,
            ExecutionModel::ParallelContextPropagated
        );
        for (case, bad) in [
            (
                "no test id",
                result(None, Some(0), Some(("w1", "a", 0)), true),
            ),
            (
                "empty test id",
                result(Some(""), Some(0), Some(("w1", "a", 0)), true),
            ),
            (
                "test id disagrees",
                result(Some("a"), Some(0), Some(("w1", "b", 0)), true),
            ),
            (
                "no worker",
                result(Some("a"), Some(0), Some(("", "a", 0)), true),
            ),
            ("observed, no scope", result(Some("a"), Some(0), None, true)),
            (
                "no retry",
                result(Some("a"), None, Some(("w1", "a", 0)), true),
            ),
            (
                "retry disagrees",
                result(Some("a"), Some(1), Some(("w1", "a", 0)), true),
            ),
        ] {
            let declaration = declared(&[exact.clone(), bad]);
            assert_eq!(
                declaration.execution_model,
                ExecutionModel::ParallelUnattributed,
                "{case}"
            );
            assert_eq!(declaration.limitations.len(), 6, "{case}");
            assert_eq!(declaration.limitations[0].id, "vitest-no-worker");
        }
        assert_eq!(
            declared(&[]).execution_model,
            ExecutionModel::ParallelUnattributed
        );
    }

    /// A JavaScript run's archive is read result by result: malformed files
    /// are named, a run that recorded nothing gets the command's own result,
    /// background server records get a runner of their own, and the
    /// declaration and model are added.
    #[test]
    fn records_are_parsed_on_every_core_in_their_order() {
        let records = (0..500).collect::<Vec<usize>>();
        // Later records take longer, so workers finish out of order.
        let parsed = parse_records_in_order(&records, |record| {
            std::thread::sleep(std::time::Duration::from_micros((*record % 7) as u64 * 50));
            Ok(*record * 2)
        })
        .unwrap();
        assert_eq!(
            parsed,
            (0..500).map(|record| record * 2).collect::<Vec<_>>()
        );
        // Of several that fail, the first in order is the error.
        let failed = parse_records_in_order(&records, |record| {
            if *record == 499 || *record == 37 || *record == 401 {
                Err(format!("record {record}"))
            } else {
                Ok(*record)
            }
        });
        assert_eq!(failed, Err("record 37".to_owned()));
        assert_eq!(
            parse_records_in_order(&Vec::<usize>::new(), |record| Ok(*record)),
            Ok(Vec::new())
        );
    }

    #[test]
    fn interleaved_bun_snapshots_keep_the_last_complete_record_per_attempt() {
        let entry = |path: &str, contents: &[u8]| EvidenceArchiveEntry {
            path: path.into(),
            contents: contents.to_vec(),
        };
        let shared = |bytes: &[u8]| entry("snapshots-w.bun", bytes);
        let mut entries = vec![
            shared(b"b-2\tfirst\na-1\tsecond\nb-2\tthird\nb-2\tlast"),
            entry("attempt-a-1.bun.jsonl", b"separate\n"),
            entry("snapshots-x.bun", b"c-1\tother\n"),
            entry("snapshots-other/more.bun", b"unrelated"),
        ];
        bun_snapshots(&mut entries).unwrap();
        assert_eq!(
            entries,
            [
                entry("attempt-a-1/mcdc.json", b"separate"),
                entry("attempt-b-2/mcdc.json", b"third"),
                entry("attempt-c-1/mcdc.json", b"other"),
                entry("snapshots-other/more.bun", b"unrelated"),
            ]
        );
        for bad in [
            "",
            "broken",
            "a\tfirst\nb\tpartial",
            "../a\tline\n",
            "\tline\n",
        ] {
            assert!(bun_snapshots(&mut vec![shared(bad.as_bytes())]).is_err());
        }
    }

    #[test]
    fn javascript_archive_entries_are_read_or_refused_by_name() {
        let entry = |path: &str, contents: &[u8]| EvidenceArchiveEntry {
            path: path.into(),
            contents: contents.to_vec(),
        };
        let read = |entries: Vec<EvidenceArchiveEntry>, exit: i32| {
            javascript_archive_entries(entries, &[], "run", exit).map(|(entries, _)| entries)
        };
        let good =
            serde_json::to_vec(&result(Some("a"), Some(0), Some(("w1", "a", 0)), true)).unwrap();
        let snapshot = "attempt-a.bun.jsonl";
        for before in [b"".as_slice(), b"{\"status\":\"unknown\"}\n"] {
            let text = [before, &good, b"\n{\"status\":\"pass"].concat();
            let saved = read(vec![entry(snapshot, &text)], 1).unwrap();
            let record = saved
                .iter()
                .find(|e| e.path == "attempt-a/mcdc.json")
                .unwrap();
            assert_eq!(record.contents, good);
        }
        let mut unrelated = entry("other.bun.jsonl", b"");
        last_bun_snapshot(&mut unrelated).unwrap();
        unrelated.path = "attempt-logs/more.bun.jsonl".into();
        last_bun_snapshot(&mut unrelated).unwrap();
        for (entries, said) in [
            (vec![entry(snapshot, b"{")], "no complete Bun snapshot"),
            (
                vec![entry(snapshot, b"{}\n{\n")],
                "invalid attempt-a/mcdc.json",
            ),
            (
                vec![entry("results/a/mcdc.json", b"{")],
                "invalid results/a/mcdc.json",
            ),
            (
                vec![entry("w.mcdc.jsonl", &good)],
                "does not end with a newline",
            ),
            (
                vec![entry(
                    "w.mcdc.jsonl",
                    &[good.as_slice(), b"\n\n", good.as_slice(), b"\n"].concat(),
                )],
                "blank record at line 2",
            ),
            (
                vec![entry("w.mcdc.jsonl", b"{}\n")],
                "invalid w.mcdc.jsonl record at line 1",
            ),
        ] {
            let error = read(entries, 0).unwrap_err();
            assert!(error.contains(said), "{said}: {error}");
        }
        let declaration = |entries: &[EvidenceArchiveEntry]| -> serde_json::Value {
            serde_json::from_slice(
                &entries
                    .iter()
                    .find(|e| e.path == "frontend.json")
                    .unwrap()
                    .contents,
            )
            .unwrap()
        };
        // Nothing recorded: the command's own result, failed with its exit.
        let empty = read(vec![], 3).unwrap();
        let command = empty
            .iter()
            .find(|e| e.path == "results/command/mcdc.json")
            .unwrap();
        assert!(String::from_utf8_lossy(&command.contents).contains("\"status\":\"failed\""));
        assert!(empty.iter().any(|e| e.path == "coverage-model.json"));
        let timed_out = read(vec![], supercov_contracts::COMMAND_TIMEOUT_EXIT_CODE).unwrap();
        assert!(
            String::from_utf8_lossy(
                &timed_out
                    .iter()
                    .find(|e| e.path == "results/command/mcdc.json")
                    .unwrap()
                    .contents
            )
            .contains("timedOut")
        );
        let with_server = read(
            vec![
                entry("w.mcdc.jsonl", &[good.as_slice(), b"\n"].concat()),
                entry("server/background/p1.jsonl", b"{}\n"),
            ],
            0,
        )
        .unwrap();
        let runners = declaration(&with_server)["runners"]
            .as_array()
            .unwrap()
            .iter()
            .map(|runner| runner["runner"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(runners, ["background", "vitest"]);
    }
}

/// How a run ended: the command's exit code, and the run it published,
/// which a strong pass does not.
struct Finished {
    exit_code: i32,
    run: Option<Box<DirectJavascriptRunResult>>,
}

impl Finished {
    fn strong(exit_code: i32) -> Self {
        Self {
            exit_code,
            run: None,
        }
    }

    fn published(run: Box<DirectJavascriptRunResult>) -> Self {
        Self {
            exit_code: run.exit_code,
            run: Some(run),
        }
    }
}

pub fn run_direct_javascript(
    request: &DirectJavascriptRunRequest,
    diagnostics: &mut dyn std::io::Write,
) -> Result<DirectJavascriptRunResult, DirectJavascriptRunError> {
    if request.strong.is_some() {
        return Err(DirectJavascriptRunError::Failed(
            "a strong pass ran where a run was asked for".into(),
        ));
    }
    let finished = run_javascript(request, diagnostics)?;
    Ok(*finished
        .run
        .expect("a run that is no strong pass publishes one"))
}

/// A strong pass (`supercov runs <id> mutants test`): the command over a copy
/// with every listed mutant behind a switch, the driver running the plan.
/// Publishes no run; the verdicts are in `strong.results`. Returns the
/// command's exit code.
pub fn run_strong_javascript(
    request: &DirectJavascriptRunRequest,
    diagnostics: &mut dyn std::io::Write,
) -> Result<i32, DirectJavascriptRunError> {
    if request.strong.is_none() {
        return Err(DirectJavascriptRunError::Failed(
            "a strong pass needs its plan".into(),
        ));
    }
    // A strong pass publishes no run: its verdicts are in its results.
    let finished = run_javascript(request, diagnostics)?;
    Ok(finished.exit_code)
}

/// The further invocations a strong pass's driver asks for, in `restart`
/// records in the results (`playwrightStrong.mjs`): each starts the command
/// again with the job in `SUPERCOV_STRONG_RESTART`, and a job that says
/// `everywhere` (one mutant a server ran outside any request) with the
/// mutant switched on in every process from its start
/// (`SUPERCOV_ACTIVE_MUTANT`). A job's own invocation may ask for more (the
/// survivors' other candidates, kills to confirm alone); they run in turn.
/// Each invocation's output goes to a log beside the results. A Vitest pass
/// asks for none.
fn run_strong_restarts(
    strong: &StrongRun,
    command: &[String],
    workspace: &Path,
    overrides: BTreeMap<String, String>,
    supervisor: &ProcessSupervisor,
    options: SupervisionOptions,
    diagnostics: &mut dyn std::io::Write,
) -> Result<(), DirectJavascriptRunError> {
    let mut read = 0usize;
    let mut number = 0usize;
    let mut asked;
    // Every pass that can ask for more asks for fewer: a bound, all the same.
    loop {
        let text = std::fs::read_to_string(&strong.results).unwrap_or_default();
        let lines = text.lines().collect::<Vec<_>>();
        let jobs = lines[read.min(lines.len())..]
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|record| record.get("restart").cloned())
            .collect::<Vec<_>>();
        read = lines.len();
        asked = !jobs.is_empty();
        for job in jobs {
            let path = strong
                .results
                .with_file_name(format!("restart-{number}.json"));
            let log = strong
                .results
                .with_file_name(format!("restart-{number}.log"));
            number += 1;
            // fault-site: javascript-run.run-strong-restarts
            crate::fault_fs::write(
                &path,
                serde_json::to_vec(&job).expect("plain data serializes"),
            )
            .map_err(|error| format!("{}: {error}", path.display()))?;
            // One mutant a Playwright invocation: each runner switches its
            // own on for the processes it starts.
            let batch = job["batch"] == true;
            let everywhere = job["everywhere"] == true && !batch;
            let mutants = job["mutants"].as_array().map_or(0, Vec::len);
            let _ = writeln!(
                diagnostics,
                "[supercov] strong pass {}: {} mutant(s), {}{} ({})",
                path.file_stem().unwrap_or_default().to_string_lossy(),
                mutants,
                job["kind"].as_str().unwrap_or("alone"),
                if batch {
                    ", one an invocation of Playwright, its server started with it switched on"
                } else if everywhere {
                    ", every process started with it switched on"
                } else {
                    ""
                },
                job["reason"].as_str().unwrap_or("restart")
            );
            let mut environment = overrides.clone();
            if everywhere && let Some(mutant) = job["mutants"][0]["mutant"].as_str() {
                environment.insert("SUPERCOV_ACTIVE_MUTANT".into(), mutant.to_owned());
            }
            environment.insert("SUPERCOV_STRONG_RESTART".into(), path.display().to_string());
            let plan = ExecutionPlan {
                preparation: Vec::new(),
                test: ExecutionPhase {
                    name: "test".into(),
                    kind: PhaseKind::Test,
                    command: CommandSpec {
                        program: command[0].clone().into(),
                        arguments: command[1..].iter().map(OsString::from).collect(),
                        cwd: workspace.to_owned(),
                        environment: Some(environment_with(environment)),
                        captured_output: Some(log),
                        keep_failed_output: true,
                        console: None,
                    },
                },
            };
            let execution = execute_plan_with_supervisor(
                supervisor,
                &plan,
                options,
                diagnostics,
                |_, _| Ok(()),
            )
            .map_err(|error| DirectJavascriptRunError::Failed(error.to_string()))?;
            judge_playwright_pass(
                strong,
                Some(&path),
                workspace,
                execution.interrupted_signal.is_some(),
            );
            // An interrupted pass ends here; the mutants left have no verdict.
            if execution.interrupted_signal.is_some() {
                return Ok(());
            }
        }
        if !asked || number >= 1_000 {
            return Ok(());
        }
    }
}

/// Decides a Playwright pass's verdicts once its command has ended, with
/// every invocation of Playwright it started (`judge` in
/// `playwrightStrongReporter.mjs`): a harness may start several at once, each
/// with a share of the tests, and a mutant's rows may be in any of them. A
/// pass that started no Playwright left no work, and has nothing to judge.
/// A round a signal or the budget stopped (`stopped`) leaves what it did not
/// finish without a verdict, for the next pass: it is not a round whose
/// tests ran to their end and decided nothing.
fn judge_playwright_pass(
    strong: &StrongRun,
    restart: Option<&Path>,
    workspace: &Path,
    stopped: bool,
) {
    let name = restart
        .and_then(Path::file_stem)
        .map_or_else(|| "main".into(), |stem| stem.to_string_lossy().into_owned());
    let round = strong.results.with_file_name("playwright").join(name);
    if !round.join("pass.json").is_file() {
        return;
    }
    let _ = std::process::Command::new("node")
        .arg(workspace.join(".supercov/node_modules/playwrightStrongReporter.mjs"))
        .current_dir(workspace)
        .env_remove("NODE_OPTIONS")
        .env("SUPERCOV_STRONG_PLAN", &strong.plan)
        .env("SUPERCOV_STRONG_RESULTS", &strong.results)
        .envs(restart.map(|path| ("SUPERCOV_STRONG_RESTART", path)))
        .envs(stopped.then_some(("SUPERCOV_STRONG_STOPPED", "1")))
        .stdout(std::process::Stdio::null())
        .status();
}

/// V8's coverage files a command left (NODE_V8_COVERAGE set around Supercov)
/// read through the copies' maps, as the command's processes would have read
/// the author's files: a process writes its file after its own exit handlers,
/// so the files are rewritten once the command is done, before they flow back.
fn rewrite_v8_coverage(workspace: &Path) {
    let Some(directory) = std::env::var_os("NODE_V8_COVERAGE") else {
        return;
    };
    let directory = workspace.join(directory);
    let script = workspace.join(".supercov/node_modules/v8Coverage.cjs");
    let program = format!(
        "require({}).rewriteV8Coverage({})",
        serde_json::Value::from(script.to_string_lossy()),
        serde_json::Value::from(directory.to_string_lossy()),
    );
    let _ = std::process::Command::new("node")
        .args(["-e", &program])
        .current_dir(workspace)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_V8_COVERAGE")
        .stdout(std::process::Stdio::null())
        .status();
}

/// A shell command that builds and then tests, `sh -c "<build> && <tests>"`:
/// the shell, the build's steps and the tests' steps. The jobs driver starts
/// the command once per job, and a build in it ran in every job: on
/// supergateway, `npm run build` (its `prebuild` deletes `dist`, then `tsc`
/// writes it again) ran thousands of times, under the tests of the jobs
/// beside it, which start `node dist/index.js`. The switched copy builds the
/// same with any mutant, as a switch is read while the tests run, so the
/// driver builds it once and each job runs the tests' steps.
///
/// Only a script that is a plain chain of `&&` is split, its build's steps
/// first and every step after them not a build (`builds`: a step that names
/// `build`, a `build:` or `:build` script, or a script that runs one; a bare
/// `tsc` is not one, and such a command stays whole): a pipe, `||`,
/// `;`, a background `&`, a subshell, a substitution or a line break leaves
/// the command whole, as does a script with arguments after it.
fn build_then_test(command: &[String], workspace: &Path) -> Option<(String, String, String)> {
    let [shell, flag, script] = command else {
        return None;
    };
    if !matches!(
        shell.rsplit('/').next(),
        Some("sh" | "bash" | "dash" | "zsh")
    ) || flag != "-c"
    {
        return None;
    }
    let steps = and_steps(script)?;
    let scripts = package_scripts(workspace);
    let built = steps
        .iter()
        .take_while(|step| builds(step, &scripts, &mut std::collections::BTreeSet::new()))
        .count();
    let rest = &steps[built..];
    if built == 0
        || rest.is_empty()
        || rest
            .iter()
            .any(|step| builds(step, &scripts, &mut std::collections::BTreeSet::new()))
    {
        return None;
    }
    Some((
        shell.clone(),
        steps[..built].join(" && "),
        rest.join(" && "),
    ))
}

/// The steps of a script that is a chain of `&&` and nothing else a shell
/// reads between commands, each trimmed; `None` for any other script.
fn and_steps(script: &str) -> Option<Vec<String>> {
    let mut steps = Vec::new();
    let mut step = String::new();
    let mut chars = script.chars().peekable();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\\' if !single => {
                step.push(c);
                step.push(chars.next()?);
                continue;
            }
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            // A substitution runs a command of its own, in quotes or not.
            '`' if !single => return None,
            '$' if !single && chars.peek() == Some(&'(') => return None,
            _ if single || double => {}
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                steps.push(std::mem::take(&mut step));
                continue;
            }
            '&' | '|' | ';' | '(' | ')' | '\n' | '\r' => return None,
            _ => {}
        }
        step.push(c);
    }
    if single || double {
        return None;
    }
    steps.push(step);
    let steps = steps
        .into_iter()
        .map(|step| step.trim().to_owned())
        .collect::<Vec<_>>();
    (steps.len() > 1 && steps.iter().all(|step| !step.is_empty())).then_some(steps)
}

/// What a strong pass starts: the command itself, which Vitest's and
/// Playwright's configurations turn into their drivers, or, where a mutant's
/// candidates ran under a runner of `JAVASCRIPT_JOB_RUNNERS`, or under
/// several Vitests, a package's each, which would each take the whole plan
/// for theirs, the jobs driver with the command after `--`. It runs on Bun where the command is Bun's. A command
/// that builds and then tests (`build_then_test`) gives the driver its build
/// (`--build=<words as JSON>`), run once, and its tests' steps as the
/// command.
fn strong_command(strong: &StrongRun, command: &[String], workspace: &Path) -> Vec<String> {
    let Some(plan) = std::fs::read(&strong.plan)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return command.to_vec();
    };
    let tests = plan["tests"].as_array().cloned().unwrap_or_default();
    let candidates = plan["mutants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|mutant| mutant.get("decided").is_none_or(serde_json::Value::is_null))
        .flat_map(|mutant| mutant["candidates"].as_array().cloned().unwrap_or_default())
        .filter_map(|candidate| candidate["test"].as_u64())
        .filter_map(|test| tests.get(test as usize));
    let mut vitests = HashSet::new();
    let mut jobs = false;
    for test in candidates {
        let [runner, id] = ["runner", "id"].map(|name| test[name].as_str().unwrap_or_default());
        jobs |= crate::strong_driver::JAVASCRIPT_JOB_RUNNERS.contains(&runner);
        if runner == "vitest" {
            // `vitest:<package>:<id>` (provenance.cjs).
            vitests.insert(id.rsplit_once(':').map(|(package, _)| package));
        }
    }
    if !jobs && vitests.len() < 2 {
        return command.to_vec();
    }
    let on_bun = command.first().is_some_and(|program| {
        Path::new(program)
            .file_stem()
            .is_some_and(|stem| stem == "bun")
    });
    let mut driver = vec![
        if on_bun {
            command[0].clone()
        } else {
            "node".to_owned()
        },
        workspace
            .join(".supercov/node_modules/strongJobs.mjs")
            .display()
            .to_string(),
    ];
    if let Some((shell, build, tests)) = build_then_test(command, workspace) {
        driver.push(format!(
            "--build={}",
            serde_json::json!([shell.clone(), "-c", build])
        ));
        driver.extend(["--".to_owned(), shell, "-c".to_owned(), tests]);
        return driver;
    }
    driver.push("--".to_owned());
    driver.extend(command.iter().cloned());
    driver
}

/// Strong mode for the run's own instrumentation, set back when it ends.
/// Only the files the plan has a mutant to run in get switches: written
/// for the processes that instrument on their own beside the results
/// (`SUPERCOV_STRONG_FILES`), and set for this one.
struct StrongModeGuard(bool);

impl StrongModeGuard {
    fn set(strong: Option<&StrongRun>) -> Self {
        if let Some(strong) = strong {
            crate::js_instrumenter::set_strong_mode(Some(true));
            crate::js_instrumenter::set_strong_files(strong.switched_files());
        }
        Self(strong.is_some())
    }
}

impl Drop for StrongModeGuard {
    fn drop(&mut self) {
        if self.0 {
            crate::js_instrumenter::set_strong_mode(None);
            crate::js_instrumenter::set_strong_files(None);
        }
    }
}
