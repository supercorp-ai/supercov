//! JavaScript source frontend for Rust-owned executions.
//!
//! The frontend mutates only an already-isolated workspace. JavaScript files
//! are transformed by the Rust instrumenter; the small Node/browser runtime
//! remains a language shim and is copied into the workspace under `.supercov`.

use crate::fault_fs::{self as fs, OpenOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    js_instrumenter::{
        CandidateBranch, CandidateDecision, CandidateError, CandidateLimitation, CandidatePoint,
        instrument_with_import_policy,
    },
    project_discovery::CoverageProject,
    source_discovery::{SourceLimitation, SourceScope},
};

const RUNTIME_INSTANCE_MARKER: &str = "__SUPERCOV_RUNTIME_INSTANCE__";
const FRONTEND_CACHE_SCHEMA_VERSION: u32 = 3;
const FRONTEND_CACHE_FILE: &str = ".supercov/frontend-cache.json";
const FRONTEND_CACHE_DIRECTORY: &str = ".supercov/frontend-cache-artifacts";
/// Each file Supercov rewrites, as its author wrote it, and the list of them.
/// A linter, formatter or type check run by the test command reads these
/// instead (register.mjs); both sit under node_modules, which none of them
/// walk into.
const AUTHORED_DIRECTORY: &str = ".supercov/node_modules/.authored";
const AUTHORED_LIST: &str = ".supercov/node_modules/authored-sources.json";
const CHANGED_DIRECTORY: &str = ".supercov/node_modules/.changed";
/// Where each copy's layout is kept (`inline_instrumentation_map`), apart
/// from the copy: the copy's own map is read by every tool that loads it, the
/// layout only by what reads V8's coverage of it (v8Coverage.cjs).
const LAYOUT_DIRECTORY: &str = ".supercov/node_modules/.layout";
/// Every runtime file the frontend writes, embedded by its name.
macro_rules! runtime_files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../runtime-assets/javascript/", $name)))),*]
    };
}
const RUNTIME_FILES: &[(&str, &[u8])] = runtime_files![
    "atomic.cjs",
    "authoredView.cjs",
    "ava.mjs",
    "beforeProgram.cjs",
    "bootstrap.cjs",
    "bunTest.mjs",
    "capability.mjs",
    "childProcesses.cjs",
    "coverageTools.cjs",
    "diagnostics.cjs",
    "failureOutput.cjs",
    "frameworks.cjs",
    "jest.cjs",
    "jest.config.mjs",
    "jestReporter.mjs",
    "jestRuntime.cjs",
    "jestTransform.cjs",
    "launchSupervisor.cjs",
    "mocha.mjs",
    "moduleHooks.cjs",
    "nodeAssert.cjs",
    "nodeAssert.mjs",
    "nodeAssertAdapter.cjs",
    "nodeAssertStrict.cjs",
    "nodeAssertStrict.mjs",
    "nodeTest.cjs",
    "nodeTest.mjs",
    "nodeTestTopLevel.cjs",
    "nodeTypes.cjs",
    "playwright.mjs",
    "playwrightCacheThread.mjs",
    "playwrightEntry.cjs",
    "playwrightReporter.mjs",
    "playwrightStrong.mjs",
    "playwrightStrongReporter.mjs",
    "processStart.cjs",
    "provenance.cjs",
    "register.mjs",
    "resolve-loader.mjs",
    "runnerEntry.cjs",
    "runnerEvidence.cjs",
    "runtime.mjs",
    "snapshots.mjs",
    "sourceMaps.cjs",
    "sourceText.cjs",
    "strongAvaHost.mjs",
    "strongJestHost.mjs",
    "strongJob.cjs",
    "strongJobs.mjs",
    "strongMochaHost.mjs",
    "strongNodeHost.mjs",
    "strongVitestHost.mjs",
    "supportNotes.cjs",
    "tap.mjs",
    "transport.cjs",
    "v8Coverage.cjs",
    "v8CoverageHook.cjs",
    "vitest.mjs",
    "vitestBrowser.mjs",
    "vitestCache.cjs",
    "vitestReporter.mjs",
    "vitestStrong.mjs",
    "vitestStrongReporter.mjs",
    "vitestStrongSpawner.mjs",
];
static UNIQUE: AtomicU64 = AtomicU64::new(0);

/// Where the setup phase spends its time.
///
/// The timings line reports `setup` as one number, and one number cannot say
/// which operation is slow: on a Windows runner it read 18.7 s for the same
/// two-file fixture that takes 0.4-0.6 s on macOS -- per-file syncs, as it
/// turned out. Every file operation the frontend performs adds to these
/// counters, and `SUPERCOV_PHASE_TIMING=1`
/// prints them beside the phase, so the next platform surprise is measured
/// rather than guessed at. The stage counters (runtime, configs, sources,
/// assertions, cache) partition the phase; the operation counters cut across
/// those stages, and `instrument` is the parsing and rewriting inside
/// `sources`, with the rest of that stage being the writes.
struct SetupAccounting {
    files: AtomicU64,
    bytes: AtomicU64,
    create_ns: AtomicU64,
    write_ns: AtomicU64,
    rename_ns: AtomicU64,
    directories: AtomicU64,
    directory_retries: AtomicU64,
    directory_ns: AtomicU64,
    runtime_ns: AtomicU64,
    config_ns: AtomicU64,
    sources_ns: AtomicU64,
    instrument_ns: AtomicU64,
    assertion_ns: AtomicU64,
    cache_ns: AtomicU64,
}

static SETUP: SetupAccounting = SetupAccounting {
    files: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
    create_ns: AtomicU64::new(0),
    write_ns: AtomicU64::new(0),
    rename_ns: AtomicU64::new(0),
    directories: AtomicU64::new(0),
    directory_retries: AtomicU64::new(0),
    directory_ns: AtomicU64::new(0),
    runtime_ns: AtomicU64::new(0),
    config_ns: AtomicU64::new(0),
    sources_ns: AtomicU64::new(0),
    instrument_ns: AtomicU64::new(0),
    assertion_ns: AtomicU64::new(0),
    cache_ns: AtomicU64::new(0),
};

fn account(counter: &AtomicU64, started: Instant) {
    counter.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

fn accounted_ms(counter: &AtomicU64) -> f64 {
    counter.load(Ordering::Relaxed) as f64 / 1_000_000.0
}

fn counted(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

/// The error a test injects in place of instrumenting a file: a broken
/// invariant of Supercov's own, which stops the run.
fn injected_instrumentation_error<T>() -> Result<T, crate::js_instrumenter::CandidateError> {
    Err(crate::js_instrumenter::CandidateError::UnknownSourceType(
        "injected".into(),
    ))
}

fn timed<T>(counter: &AtomicU64, operation: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = operation();
    account(counter, started);
    value
}

/// One line saying where the setup phase went, when `SUPERCOV_PHASE_TIMING=1`
/// asked for it.
pub fn setup_timing_detail() -> Option<String> {
    if std::env::var("SUPERCOV_PHASE_TIMING").as_deref() != Ok("1") {
        return None;
    }
    Some(format!(
        "setup detail runtime={:.1}ms configs={:.1}ms sources={:.1}ms (instrument={:.1}ms) \
assertions={:.1}ms cache={:.1}ms | files={} bytes={} create={:.1}ms write={:.1}ms \
rename={:.1}ms | directories={} retries={} directory-wait={:.1}ms",
        accounted_ms(&SETUP.runtime_ns),
        accounted_ms(&SETUP.config_ns),
        accounted_ms(&SETUP.sources_ns),
        accounted_ms(&SETUP.instrument_ns),
        accounted_ms(&SETUP.assertion_ns),
        accounted_ms(&SETUP.cache_ns),
        counted(&SETUP.files),
        counted(&SETUP.bytes),
        accounted_ms(&SETUP.create_ns),
        accounted_ms(&SETUP.write_ns),
        accounted_ms(&SETUP.rename_ns),
        counted(&SETUP.directories),
        counted(&SETUP.directory_retries),
        accounted_ms(&SETUP.directory_ns),
    ))
}

#[derive(Debug)]
pub enum JavascriptFrontendError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Instrument {
        file: String,
        source: CandidateError,
    },
    Serialize(serde_json::Error),
    UnsafeSourcePath(String),
}

impl std::fmt::Display for JavascriptFrontendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Instrument { file, source } => {
                write!(formatter, "failed to instrument {file}: {source}")
            }
            Self::Serialize(error) => write!(formatter, "failed to serialize manifest: {error}"),
            Self::UnsafeSourcePath(file) => write!(formatter, "unsafe source path: {file}"),
        }
    }
}

impl std::error::Error for JavascriptFrontendError {}

fn io_error(path: &Path, source: io::Error) -> JavascriptFrontendError {
    JavascriptFrontendError::Io {
        path: path.to_owned(),
        source,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JavascriptManifest {
    pub decisions: Vec<CandidateDecision>,
    pub points: Vec<CandidatePoint>,
    pub branches: Vec<CandidateBranch>,
    pub limitations: Vec<CandidateLimitation>,
    pub scope: SourceScope,
    /// What each instrumented module's probes number, by the key the module
    /// carries in place of its ids.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub probe_tables: BTreeMap<String, crate::coverage_report::ProbeTableIds>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedJavascriptFrontend {
    pub manifest: JavascriptManifest,
    pub manifest_path: PathBuf,
    pub preload_path: PathBuf,
    pub playwright_config_path: PathBuf,
    pub vitest_config_path: PathBuf,
    pub assertion_calls: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JavascriptFrontendCache {
    schema_version: u32,
    key: String,
    pub(crate) images: bool,
    assertion_calls: usize,
    artifacts: Vec<JavascriptFrontendCacheArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JavascriptFrontendCacheArtifact {
    path: String,
    cache_file: String,
    sha256: String,
}

fn safe_relative(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

fn regular_file(workspace: &Path, relative: &str) -> bool {
    safe_relative(Path::new(relative))
        && fs::symlink_metadata(workspace.join(relative))
            .is_ok_and(|metadata| metadata.file_type().is_file())
}

fn valid_cached_artifact(workspace: &Path, artifact: &JavascriptFrontendCacheArtifact) -> bool {
    let expected_cache_file = format!("{FRONTEND_CACHE_DIRECTORY}/{}", artifact.sha256);
    if !safe_relative(Path::new(&artifact.path))
        || !safe_relative(Path::new(&artifact.cache_file))
        || artifact.cache_file != expected_cache_file
        || artifact.sha256.len() != 64
        || !artifact
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return false;
    }
    let Ok(contents) = fs::read(workspace.join(&artifact.cache_file)) else {
        return false;
    };
    format!("{:x}", Sha256::digest(&contents)) == artifact.sha256
}

pub fn read_javascript_frontend_cache(
    workspace: &Path,
    key: &str,
) -> Option<JavascriptFrontendCache> {
    let metadata: JavascriptFrontendCache =
        serde_json::from_slice(&fs::read(workspace.join(FRONTEND_CACHE_FILE)).ok()?).ok()?;
    // Each artifact is read and hashed on a core of its own: one after
    // another, a large project's were most of a cached run's start.
    if metadata.schema_version != FRONTEND_CACHE_SCHEMA_VERSION
        || metadata.key != key
        || metadata.artifacts.is_empty()
        || crate::threads::parallel_map(&metadata.artifacts, |artifact| {
            valid_cached_artifact(workspace, artifact)
        })
        .contains(&false)
    {
        return None;
    }
    Some(metadata)
}

pub fn javascript_frontend_reuse_paths(cache: &JavascriptFrontendCache) -> Vec<PathBuf> {
    let _ = cache;
    vec![
        PathBuf::from(FRONTEND_CACHE_FILE),
        PathBuf::from(FRONTEND_CACHE_DIRECTORY),
    ]
}

/// Restores a file, with the time its cached copy has where that is `at`.
fn restore_cached_file(
    path: &Path,
    contents: &[u8],
    at: Option<SystemTime>,
) -> Result<(), JavascriptFrontendError> {
    // A path read back from the cache is checked, not trusted.
    let parent = path
        .parent()
        .ok_or_else(|| JavascriptFrontendError::UnsafeSourcePath(path.display().to_string()))?;
    create_directory_all(parent)?;
    let temporary = parent.join(format!(".supercov-restore-{}", unique()));
    let result = (|| {
        fs::write(&temporary, contents).map_err(|source| io_error(&temporary, source))?;
        if let Some(at) = at {
            // One that takes no time keeps that of the run.
            let _ = fs::open_with(OpenOptions::new().write(true), &temporary)
                .and_then(|file| file.set_modified(at));
        }
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
                fs::remove_file(path).map_err(|source| io_error(path, source))?;
            }
            Ok(_) => {
                return Err(JavascriptFrontendError::UnsafeSourcePath(
                    path.display().to_string(),
                ));
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(io_error(path, source)),
        }
        fs::rename(&temporary, path).map_err(|source| io_error(path, source))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn load_cached_javascript_frontend(
    workspace: &Path,
    cache: &JavascriptFrontendCache,
    newest_copied: SystemTime,
) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
    // Restored side by side, as they were written: one after another, the
    // copy of a large project restored from the cache took longer than
    // instrumenting it. The first artifact that fails is the error.
    crate::threads::parallel_map(&cache.artifacts, |artifact| {
        let cache_path = workspace.join(&artifact.cache_file);
        // fault-site: javascript-frontend.load-cached-javascript-frontend.read-1
        let contents = fs::read(&cache_path).map_err(|source| io_error(&cache_path, source))?;
        if format!("{:x}", Sha256::digest(&contents)) != artifact.sha256 {
            return Err(JavascriptFrontendError::UnsafeSourcePath(format!(
                "corrupt frontend cache artifact {}",
                artifact.cache_file
            )));
        }
        let destination = workspace.join(&artifact.path);
        // A file nothing was changed in is there already, as copied from the
        // project with the time it has there.
        if fs::symlink_metadata(&destination).is_ok_and(|metadata| metadata.file_type().is_file())
            && fs::read(&destination).is_ok_and(|copied| copied == contents)
        {
            return Ok(());
        }
        // The time it was first written, so a tool that knows a file by its
        // time (ts-jest) finds what it kept for it. Only where that is newer
        // than all that was copied: a build that compares times has to find
        // an instrumented source newer than the output it already has.
        let at = fs::metadata(&cache_path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .filter(|at| *at > newest_copied);
        restore_cached_file(&destination, &contents, at)
    })
    .into_iter()
    .collect::<Result<(), _>>()?;
    let generated = workspace.join(".supercov");
    let manifest_path = generated.join("manifest.json");
    let manifest = serde_json::from_slice(
        // fault-site: javascript-frontend.load-cached-javascript-frontend.read-2
        &fs::read(&manifest_path).map_err(|source| io_error(&manifest_path, source))?,
    )
    .map_err(JavascriptFrontendError::Serialize)?;
    Ok(PreparedJavascriptFrontend {
        manifest,
        manifest_path,
        preload_path: generated.join("node_modules/register.mjs"),
        playwright_config_path: generated.join("playwright.config.mjs"),
        vitest_config_path: generated.join("vitest.config.mjs"),
        assertion_calls: cache.assertion_calls,
    })
}

fn frontend_artifact_paths(
    workspace: &Path,
    project: &CoverageProject,
    authored: &BTreeSet<String>,
) -> Vec<String> {
    let mut artifacts = vec![
        ".supercov/node_modules/package.json".to_owned(),
        ".supercov/node_modules/runtime.d.mts".to_owned(),
        format!(".supercov/node_modules/{OWN_SCRIPT}"),
        ".supercov/playwright.config.mjs".to_owned(),
        ".supercov/vitest.config.mjs".to_owned(),
        ".supercov/vitestCommands.mjs".to_owned(),
        ".supercov/manifest.json".to_owned(),
        ".supercov/frontend-evidence/statement-exclusions.json".to_owned(),
        ".supercov/frontend-evidence/mutants.json".to_owned(),
        ".supercov/instrumentation-complete".to_owned(),
    ];
    artifacts.extend(
        RUNTIME_FILES
            .iter()
            .map(|(name, _)| format!(".supercov/node_modules/{name}")),
    );
    // The browser runtime the modules Next.js bundles import, written where
    // there are any: a run restored from the cache without it failed on
    // every such module ("Cannot find module .../browser-runtime.mjs").
    artifacts.push(format!(".supercov/node_modules/{SHARED_BROWSER_RUNTIME}"));
    // Scope entries outside the instrumented set may still be rewritten (assertion attribution,
    // capability imports), so they are cached like instrumented sources. Both populations feed
    // the cache key through the source digest -- nothing cached here escapes the fingerprint.
    artifacts.extend(project.source_files.iter().cloned());
    artifacts.extend(
        project
            .source_files
            .iter()
            .map(|file| format!("{LAYOUT_DIRECTORY}/{file}.json")),
    );
    artifacts.extend(
        project
            .source_scope
            .entries
            .iter()
            .map(|entry| entry.file.clone()),
    );
    for root in &project.source_roots {
        let host = if workspace.join(root).is_file() {
            Path::new(root).parent().unwrap_or_else(|| Path::new(""))
        } else {
            Path::new(root)
        };
        // A root is text, and so is every path made from it.
        for name in ["package.json", "runtime.mjs", "runtime.d.mts"] {
            let path = host.join(".supercov/node_modules").join(name);
            artifacts.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
    artifacts.extend(authored.iter().cloned());
    let rewritten = authored
        .iter()
        .map(|file| format!("{AUTHORED_DIRECTORY}/{file}"))
        .collect::<Vec<_>>();
    artifacts.extend(rewritten);
    artifacts.push(AUTHORED_LIST.to_owned());
    artifacts.sort();
    artifacts.dedup();
    artifacts.retain(|path| regular_file(workspace, path));
    artifacts
}

/// Where the authored text of the rewritten project file `file` is kept.
pub fn authored_path(workspace: &Path, file: &Path) -> PathBuf {
    workspace.join(AUTHORED_DIRECTORY).join(file)
}

/// Where the text a tool of the command gave the rewritten project file
/// `file` is kept, beside the instrumented copy and never over it.
pub fn changed_path(workspace: &Path, file: &Path) -> PathBuf {
    workspace.join(CHANGED_DIRECTORY).join(file)
}

/// The directory of every such text.
pub fn changed_directory(workspace: &Path) -> PathBuf {
    workspace.join(CHANGED_DIRECTORY)
}

/// The project files this run rewrote, as the authored list records them.
pub fn rewritten_files(workspace: &Path) -> Vec<String> {
    fs::read(workspace.join(AUTHORED_LIST))
        .ok()
        .and_then(|contents| serde_json::from_slice(&contents).ok())
        .unwrap_or_default()
}

/// The copy of `file` as it was authored, beside the instrumented one.
fn write_authored(
    workspace: &Path,
    file: &str,
    source: &str,
) -> Result<(), JavascriptFrontendError> {
    // fault-site: javascript-frontend.write-authored
    let path = checked_source_path(&workspace.join(AUTHORED_DIRECTORY), file)?;
    create_directory_all(
        path.parent()
            .expect("a path under the authored directory has a parent"),
    )?;
    atomic_write(&path, source.as_bytes())
}

fn prepend_bun_adapter(preload: Option<&mut toml_edit::Item>, adapter: &str) -> bool {
    let Some(preload) = preload else {
        return false;
    };
    if let Some(paths) = preload.as_array_mut() {
        if paths.is_empty() {
            return false;
        }
        paths.insert(0, adapter);
        return true;
    }
    if let Some(path) = preload.as_str() {
        let mut paths = toml_edit::Array::new();
        paths.push(adapter);
        paths.push(path);
        *preload = toml_edit::value(paths);
        return true;
    }
    false
}

/// Bun loads configured preloads before BUN_OPTIONS. Its first import of
/// bun:test captures the native exports, so the adapter must precede it.
/// Change only the isolated copy, keeping the authored config for tools.
fn configure_bun_preloads(
    workspace: &Path,
    authored: &mut BTreeSet<String>,
) -> Result<(), JavascriptFrontendError> {
    let files = crate::integrity::walked_configuration_files(workspace)
        .map_err(|error| io_error(workspace, io::Error::other(error)))?;
    let adapter = workspace.join(".supercov/node_modules/bunTest.mjs");
    let adapter = adapter.to_string_lossy();
    for path in files
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "bunfig.toml"))
    {
        // fault-site: javascript-frontend.configure-bun-preloads
        let source = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        // Leave malformed configs to the runner: a Node-only command may
        // share a project with Bun without ever reading its config.
        let Ok(mut document) = source.parse::<toml_edit::DocumentMut>() else {
            continue;
        };
        let changed = prepend_bun_adapter(document.get_mut("preload"), &adapter);
        let changed = prepend_bun_adapter(
            document
                .get_mut("test")
                .and_then(|test| test.get_mut("preload")),
            &adapter,
        ) || changed;
        if !changed {
            continue;
        }
        let relative = path
            .strip_prefix(workspace)
            .expect("configuration walked inside workspace");
        let file = relative.to_string_lossy().replace('\\', "/");
        // Each config is walked once, before any source is kept.
        write_authored(workspace, &file, &source)?;
        authored.insert(file);
        atomic_write(&path, document.to_string().as_bytes())?;
    }
    Ok(())
}

fn write_javascript_frontend_cache(
    workspace: &Path,
    project: &CoverageProject,
    key: &str,
    images: bool,
    assertion_calls: usize,
    authored: &BTreeSet<String>,
) -> Result<(), JavascriptFrontendError> {
    let cache_directory = workspace.join(FRONTEND_CACHE_DIRECTORY);
    create_directory_all(&cache_directory)?;
    // Never empty: the frontend's own files are always among them. Each read,
    // digested and stored on its own, across the cores.
    let paths = frontend_artifact_paths(workspace, project, authored);
    let artifacts = crate::threads::parallel_map(&paths, |path| {
        let contents = fs::read(workspace.join(path))
            .map_err(|source| io_error(&workspace.join(path), source))?;
        let sha256 = format!("{:x}", Sha256::digest(&contents));
        let cache_file = format!("{FRONTEND_CACHE_DIRECTORY}/{sha256}");
        let destination = workspace.join(&cache_file);
        if !destination.is_file() {
            atomic_write(&destination, &contents)?;
            // The next run restores the file with this one's time.
            let _ = crate::workspace::keep_time(&workspace.join(path), &destination);
        }
        Ok(JavascriptFrontendCacheArtifact {
            path: path.clone(),
            cache_file,
            sha256,
        })
    })
    .into_iter()
    .collect::<Result<Vec<_>, JavascriptFrontendError>>()?;
    let cache = JavascriptFrontendCache {
        schema_version: FRONTEND_CACHE_SCHEMA_VERSION,
        key: key.to_owned(),
        images,
        assertion_calls,
        artifacts,
    };
    let mut encoded = serde_json::to_vec_pretty(&cache).expect("plain data serializes");
    encoded.push(b'\n');
    atomic_write(&workspace.join(FRONTEND_CACHE_FILE), &encoded)
}

fn unique() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(not(windows))]
fn create_directory_all(path: &Path) -> Result<(), JavascriptFrontendError> {
    SETUP.directories.fetch_add(1, Ordering::Relaxed);
    timed(&SETUP.directory_ns, || {
        fs::create_dir_all(path).map_err(|source| io_error(path, source))
    })
}

#[cfg(windows)]
fn create_directory_all(path: &Path) -> Result<(), JavascriptFrontendError> {
    // Windows scanners and just-closed directory handles reject creation of a
    // brand-new path with ERROR_ACCESS_DENIED for as long as they hold the
    // parent open. On a hosted runner with real-time scanning that is not
    // milliseconds: the first Windows build exhausted eleven 20 ms retries on
    // the generated node_modules directory right after the mirror had filled
    // its sibling with junctions. Back off up to a few seconds against the
    // exact owned path -- never broaden or redirect the target -- and when it
    // still fails, say what every ancestor was, so a failure on a machine we
    // cannot see is a diagnosis rather than a guess.
    const ATTEMPTS: usize = 16;
    let started = std::time::Instant::now();
    SETUP.directories.fetch_add(1, Ordering::Relaxed);
    let mut delay = std::time::Duration::from_millis(20);
    for attempt in 0..ATTEMPTS {
        match fs::create_dir_all(path) {
            Ok(()) => {
                account(&SETUP.directory_ns, started);
                return Ok(());
            }
            Err(source)
                if source.kind() == io::ErrorKind::PermissionDenied && attempt + 1 < ATTEMPTS =>
            {
                SETUP.directory_retries.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(delay);
                delay = (delay * 2).min(std::time::Duration::from_millis(500));
            }
            Err(source) => {
                account(&SETUP.directory_ns, started);
                let detail = format!(
                    "{source} (after {} attempt(s) over {:?}; ancestors: {})",
                    attempt + 1,
                    started.elapsed(),
                    describe_ancestors(path)
                );
                return Err(io_error(path, io::Error::new(source.kind(), detail)));
            }
        }
    }
    unreachable!("the final directory-creation attempt always returns")
}

/// One line per path component from the root down: whether it exists and as
/// what. `symlink_metadata` is used so a reparse point is reported as a link
/// rather than as whatever it points to.
#[cfg_attr(not(windows), allow(dead_code))]
fn describe_ancestors(path: &Path) -> String {
    let mut current = PathBuf::new();
    let mut parts = Vec::new();
    for component in path.components() {
        current.push(component.as_os_str());
        let state = match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => "link",
            Ok(metadata) if metadata.file_type().is_dir() => "dir",
            Ok(_) => "file",
            // A component below a file is "not a directory" on Unix and "path
            // not found" on Windows; either way nothing exists there.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                "missing"
            }
            Err(error) => return format!("{} -> {error}", current.display()),
        };
        parts.push(format!("{}={state}", current.display()));
    }
    parts.join("; ")
}

fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), JavascriptFrontendError> {
    let parent = path
        .parent()
        .expect("a file of the workspace has a directory");
    let temporary = parent.join(format!(".supercov-write-{}", unique()));
    let result = (|| {
        let open = || fs::open_with(OpenOptions::new().write(true).create_new(true), &temporary);
        let opened = timed(&SETUP.create_ns, open);
        let mut output = match opened {
            Ok(output) => output,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                create_directory_all(parent)?;
                timed(&SETUP.create_ns, open).map_err(|source| io_error(&temporary, source))?
            }
            Err(source) => return Err(io_error(&temporary, source)),
        };
        timed(&SETUP.write_ns, || fs::write_all(&mut output, contents))
            .map_err(|source| io_error(&temporary, source))?;
        // This file is not forced to disk, deliberately. Everything the
        // frontend writes lives in the regenerable workspace cache and is
        // listed in `frontend_artifact_paths`: a later run either rewrites it
        // from the embedded assets and the project's sources, or restores it
        // from the frontend cache, which verifies each artifact's sha256 when
        // it reads the cache and again when it restores it, while mirrored
        // sources are pruned and re-copied every run. A file left half-written
        // by a crash therefore cannot be read back as if it were whole: it
        // fails its digest and is regenerated. `rename` still publishes each
        // file atomically, so no reader in this run can observe a partial one.
        // What is given up is only surviving a power loss for files the next
        // run rebuilds anyway.
        //
        // What it buys is the phase. Preparing a two-file fixture writes 61
        // files, and the syncs were most of the wait: 240-260 ms of a 290-310
        // ms phase on a Windows runner, and 190 ms of file sync plus 180 ms of
        // directory sync in a 400 ms phase on macOS. Both become 14-55 ms. A
        // Windows probe once measured this same phase at 18.7 s, which is a
        // per-sync latency of about 300 ms; a scanner busy enough to do that
        // no longer has anything here to block on.
        //
        // Durability that does matter -- evidence, run state, cache metadata
        // -- goes through `lifecycle::atomic_write`, which still syncs.
        timed(&SETUP.rename_ns, || fs::rename(&temporary, path))
            .map_err(|source| io_error(path, source))?;
        SETUP.files.fetch_add(1, Ordering::Relaxed);
        SETUP
            .bytes
            .fetch_add(contents.len() as u64, Ordering::Relaxed);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// `file` as a path inside the project, or refused. Discovery names only
/// such paths; a test fault (`javascript-source-path`) stands in for one
/// that is not, so each place that refuses one runs under test.
#[track_caller]
fn project_relative(file: &str) -> Result<&Path, JavascriptFrontendError> {
    let relative = Path::new(file);
    if crate::fault::injected_here("javascript-source-path", "project_relative")
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(JavascriptFrontendError::UnsafeSourcePath(file.to_owned()));
    }
    Ok(relative)
}

#[track_caller]
fn checked_source_path(workspace: &Path, file: &str) -> Result<PathBuf, JavascriptFrontendError> {
    project_relative(file).map(|relative| workspace.join(relative))
}

/// The specifier a source at `relative`, a path `project_relative` checked,
/// imports the runtime file `name` by.
fn runtime_specifier(relative: &Path, name: &str) -> String {
    let depth = relative
        .parent()
        .map_or(0, |parent| parent.components().count());
    if depth == 0 {
        format!("./.supercov/node_modules/{name}")
    } else {
        format!("{}.supercov/node_modules/{name}", "../".repeat(depth))
    }
}

/// The banner that exempts an instrumented source from the host project's lint
/// and type policy. The disable line comes FIRST so the host's own
/// ban-ts-comment rule cannot reject the `@ts-nocheck` below it: Next.js lints
/// instrumented sources during `next build`, and a real monorepo failed on
/// every route file. Generated and instrumented code is immune to host lint
/// policy as a class.
const GENERATED_SOURCE_BANNER: &str =
    "/* eslint-disable */\n// @ts-nocheck -- generated coverage workspace only\n";

/// Prefix `code` with that banner, keeping a shebang on the first line. `#!`
/// anywhere else is a parse error TypeScript reports as TS18026, which
/// `@ts-nocheck` cannot suppress because it is syntax and not semantics, so a
/// banner in front of it failed the build of every project whose entry point
/// is executable.
fn generated_source_banner(code: &str) -> String {
    let Some(rest) = code.strip_prefix("#!") else {
        return format!("{GENERATED_SOURCE_BANNER}{code}");
    };
    let (line, remainder) = rest.split_once('\n').unwrap_or((rest, ""));
    format!("#!{line}\n{GENERATED_SOURCE_BANNER}{remainder}")
}

/// `source`, a runtime, with this run's collector in place of its instance
/// marker; none for text with no marker.
fn isolate_runtime(source: &str, collector_id: &str) -> Option<String> {
    // Generated runtime files sit inside the lint graph of bundlers that lint
    // whatever they compile (Next.js does), so they must disarm host lint
    // policy the same way the Rust runtime does with #[allow(warnings)].
    let source = format!("/* eslint-disable */\n{source}");
    let source = source.as_str();
    let double = format!("runtimeInstanceToken = \"{RUNTIME_INSTANCE_MARKER}\"");
    let single = format!("runtimeInstanceToken = '{RUNTIME_INSTANCE_MARKER}'");
    if let Some(index) = source.find(&double) {
        let mut isolated = source.to_owned();
        isolated.replace_range(
            index..index + double.len(),
            &format!("runtimeInstanceToken = \"{collector_id}\""),
        );
        return Some(isolated);
    }
    if let Some(index) = source.find(&single) {
        let mut isolated = source.to_owned();
        isolated.replace_range(
            index..index + single.len(),
            &format!("runtimeInstanceToken = '{collector_id}'"),
        );
        return Some(isolated);
    }
    None
}

/// Inline `map` into `code` as a data-URL source map whose single source is the
/// ORIGINAL project file, with the original text embedded.
///
/// The instrumented file may have banner lines prepended AFTER the map was
/// computed (`/* eslint-disable */` and `@ts-nocheck`); VLQ mappings are
/// generated-line-relative with one `;` per line, so the map is shifted by
/// prefixing one semicolon per banner line rather than re-encoding tokens. A
/// shebang keeps the first line and maps to itself, so the banner below it
/// shifts everything after by the same amount.
///
/// The map's own fields of Supercov's (the copy's layout) are given back
/// beside the code, not inlined: every tool that loads the copy parses its
/// map.
fn inline_instrumentation_map(
    code: &str,
    map: Option<&serde_json::Value>,
    original_path: &Path,
    original_source: &str,
) -> Option<(String, serde_json::Map<String, serde_json::Value>)> {
    let map = map?.clone();
    let mut map = map;
    let object = map.as_object_mut()?;
    let banner_lines = code
        .lines()
        .skip(usize::from(code.starts_with("#!")))
        .take_while(|line| {
            line.starts_with("/* eslint-disable */") || line.starts_with("// @ts-nocheck")
        })
        .count();
    let mut mappings = object.get("mappings")?.as_str()?.to_owned();
    if banner_lines > 0 {
        mappings = format!("{}{mappings}", ";".repeat(banner_lines));
    }
    // The file's first column maps to the source's first: V8's range for the
    // whole file starts there, and c8 dropped it while Supercov's runtime
    // prologue or a banner left that line unmapped. `AAAA` keeps every
    // relative field at zero, so the rest reads the same, and `C` leaves the
    // rest of the line unmapped, so the prologue is no statement of the user's.
    //
    // c8 also takes a range whose own start is unmapped to start where its
    // line's first column maps. The line that loads the runtime has a block
    // that never runs where the preload already has, and as the first line
    // it was an uncovered branch on line 1 of every such file. The mapping
    // then goes on an empty line of its own, where no range starts. `C` is
    // still there, past that line's end: Node's own coverage looks back
    // across lines for the mapping before a position.
    let mut code = std::borrow::Cow::Borrowed(code);
    if !code.starts_with("#!") && mappings.starts_with(';') {
        mappings.insert_str(0, "AAAA,C");
        if code.starts_with(crate::js_instrumenter::RUNTIME_LOADER_START) {
            move_layout(object, &code, 0, 0, "\n");
            code = std::borrow::Cow::Owned(format!("\n{code}"));
            mappings.insert(6, ';');
        }
    }
    // So does the directive line below, with the last position mapped, where
    // that range ends.
    let directive_line = code.matches('\n').count() + 1;
    let mapped_lines = mappings.matches(';').count();
    if directive_line > mapped_lines
        && mappings.contains(|c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/')
    {
        mappings.push_str(&";".repeat(directive_line - mapped_lines));
        mappings.push_str("AAAA");
    }
    object.insert("mappings".into(), serde_json::Value::String(mappings));
    object.insert(
        "sources".into(),
        serde_json::json!([original_path.display().to_string()]),
    );
    object.insert(
        "sourcesContent".into(),
        serde_json::json!([original_source]),
    );
    let layout = object
        .keys()
        .filter(|field| field.starts_with("x_supercov"))
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|field| object.remove_entry(&field))
        .collect();
    let payload = serde_json::to_string(&map).expect("a JSON value serializes");
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(payload);
    Some((
        format!("{code}\n//# sourceMappingURL=data:application/json;base64,{encoded}\n"),
        layout,
    ))
}

/// The files a Node process may load of Supercov, as one script whose code
/// V8 gives and takes back (`v8CoverageHook.cjs`): an object of functions by
/// name, each what Node makes of a CommonJS file.
const OWN_SCRIPT: &str = "own.cjs";
/// CommonJS files that are loaded some other way: by Node, by an instrumented
/// file, by Jest in its own module system, on their own for V8's coverage, or
/// as a program.
const NOT_IN_OWN_SCRIPT: &[&str] = &[
    "bootstrap.cjs",
    "jest.cjs",
    "jestRuntime.cjs",
    "jestTransform.cjs",
    "strongWasmOut.cjs",
    "v8Coverage.cjs",
    "v8CoverageHook.cjs",
];

fn own_script(collector_id: &str) -> String {
    let parts = RUNTIME_FILES
        .iter()
        .filter(|(name, _)| {
            (name.ends_with(".cjs") || *name == "runtime.mjs") && !NOT_IN_OWN_SCRIPT.contains(name)
        })
        .map(|(name, bytes)| {
            let text = String::from_utf8(strip_source_map_reference(bytes.to_vec()))
                .expect("an embedded runtime file is UTF-8");
            // The runtime is an ES module for browsers; here it is made what
            // `part` (processStart.cjs) makes of it, but for its collector,
            // which differs between runs of one text.
            let body = match text.rsplit_once("\nexport {") {
                Some((body, exports)) => format!(
                    "\"use strict\";{}\nmodule.exports = {{{exports}",
                    body.replacen(
                        &format!("\"{RUNTIME_INSTANCE_MARKER}\""),
                        "module.instance",
                        1,
                    )
                ),
                None => text,
            };
            format!(
                "\"./{name}\": function (exports, require, module, __filename, __dirname) {{ {body}\n}},\n"
            )
        })
        .collect::<String>();
    let script = format!("({{\n{parts}}})\n");
    format!(
        "/*{:x} {collector_id}*/ {script}",
        Sha256::digest(script.as_bytes())
    )
}

/// Target-language shims are embedded in the Rust engine. Keeping a trailing
/// source-map directive would make Node and browser tooling look for source
/// maps that intentionally are not part of the runtime distribution.
fn strip_source_map_reference(mut bytes: Vec<u8>) -> Vec<u8> {
    const MARKER: &[u8] = b"\n//# sourceMappingURL=";
    if let Some(index) = bytes
        .windows(MARKER.len())
        .rposition(|window| window == MARKER)
    {
        let suffix = &bytes[index + MARKER.len()..];
        let suffix = suffix.strip_suffix(b"\n").unwrap_or(suffix);
        let suffix = suffix.strip_suffix(b"\r").unwrap_or(suffix);
        if !suffix.contains(&b'\n') && !suffix.contains(&b'\r') {
            bytes.truncate(index + 1);
        }
    }
    bytes
}

fn copy_runtime(generated: &Path, collector_id: &str) -> Result<(), JavascriptFrontendError> {
    create_directory_all(generated)?;
    atomic_write(
        &generated.join("package.json"),
        b"{\"private\":true,\"type\":\"module\"}\n",
    )?;
    RUNTIME_FILES.iter().try_for_each(|(name, bytes)| {
        let destination = generated.join(name);
        let bytes = strip_source_map_reference(bytes.to_vec());
        if *name == "runtime.mjs" {
            let text = String::from_utf8(bytes).expect("the embedded runtime is UTF-8");
            atomic_write(
                &destination,
                isolate_runtime(&text, collector_id)
                    .expect("the embedded runtime carries its instance marker")
                    .as_bytes(),
            )
        } else {
            atomic_write(&destination, &bytes)
        }
    })?;
    atomic_write(
        &generated.join(OWN_SCRIPT),
        own_script(collector_id).as_bytes(),
    )?;
    atomic_write(
        &generated.join("runtime.d.mts"),
        runtime_declarations().as_bytes(),
    )?;
    Ok(())
}

/// The runtime's helpers as TypeScript sees them from an instrumented file.
///
/// A helper that hands a value back is generic over it. Every helper used to
/// be `(...args: any[]): any`, so whatever passed through one became `any`:
/// `shared = false` read `shared?: any` once its default was wrapped, a
/// Next.js route handler read `const GET: any`, and under
/// `isolatedDeclarations` h3 failed to compile. The instrumented file is
/// `@ts-nocheck`, but the types its exports are inferred to have are what
/// every other file in the program sees.
fn runtime_declarations() -> String {
    // (helper, how many arguments come before the value it returns)
    const VALUES: &[(&str, usize)] = &[
        ("mcdcCondition", 2),
        ("mcdcEnd", 1),
        ("defaultSelectedV2", 2),
        ("optionalSelectV2", 2),
        ("selectShortV2", 2),
        ("selectRightV2", 2),
        ("selectNamedRightV2", 2),
        ("selectAssignEndV2", 2),
        ("selectPathV2", 1),
        ("selectEnd2V2", 2),
        ("selectEndV2", 2),
        ("optionalCallEndV2", 2),
        ("renderedValueV2", 2),
        ("parenthesizedAssignmentValue", 0),
        ("withRequestPhase", 0),
    ];
    const OTHERS: &[&str] = &[
        "coverageHit",
        "defaultEnteredV2",
        "mcdcBegin",
        "registerProbeV2",
        "coverageHitV2",
        "mcdcEndV2",
    ];
    // Generated files must be immune to the HOST project's lint policy --
    // the same rule the Rust runtime enforces with #[allow(warnings)].
    // Next.js runs the project's eslint over the build graph, and
    // @typescript-eslint/no-explicit-any turned every `any` below into a
    // hard "Failed to compile" for a real monorepo.
    let mut text = String::from(RUNTIME_DECLARATIONS_HEAD);
    for (name, before) in VALUES {
        let leading = (0..*before)
            .map(|index| format!("a{index}: any, "))
            .collect::<String>();
        text.push_str(&format!(
            "export declare function {name}<T>({leading}value: T, ...rest: any[]): T;\n"
        ));
    }
    for name in OTHERS {
        text.push_str(&format!(
            "export declare function {name}(...args: any[]): any;\n"
        ));
    }
    text
}

fn limitation_from_source(value: &SourceLimitation) -> CandidateLimitation {
    CandidateLimitation {
        id: value.id.clone(),
        kind: value.kind.clone(),
        file: value.file.clone(),
        line: value.line,
        column: value.column,
        source: value.source.clone(),
        reason: value.reason.clone(),
    }
}

/// Install the runtime in a file that reads it from a global, before the file
/// reads it.
///
/// A file with no `import` or `export` cannot import the runtime, so it reads
/// `globalThis.__supercovRuntime`, which the page or the preload sets. Nothing
/// sets it in a worker: Actual's database worker, a classic script in its
/// built bundle, stopped on `Cannot read properties of undefined (reading
/// 'mcdcBegin')` and the application never started. Such a file carries a
/// guarded copy of the runtime, which does nothing where a runtime is already
/// installed. In a browser suite the same goes for directly served files,
/// which read `__SUPERCOV_DIRECT_RUNTIME__` and may be loaded by a worker.
/// The copy is inserted as whole lines before the helper declarations, and the
/// source map gains as many empty lines, so every mapped position still holds.
/// A source read by a process the preload never reached -- one started in a
/// container or VM the workspace is mounted into, by an SDK that passed on
/// none of Supercov's settings -- found no runtime and threw at its first
/// probe. Each source of a direct run first loads bootstrap.cjs from the
/// workspace it was loaded from, which installs the runtime there with the
/// run's settings and does nothing where the preload already has. The line
/// goes in before the helper declarations, and the source map gains an empty
/// line, so every mapped position still holds.
fn bootstrap_loader(
    output: &mut crate::js_instrumenter::CandidateOutput,
    relative: &Path,
    browser_capable: bool,
) {
    let Some(binding) = output.runtime.as_ref() else {
        return;
    };
    // A TypeScript file's helpers carry their types; its loader is one line.
    let Some(found) = helper_declaration(
        &output.code,
        &binding.mcdc_begin,
        "globalThis.__SUPERCOV_DIRECT_RUNTIME__",
        true,
    ) else {
        return;
    };
    let guard = if browser_capable {
        "if (globalThis.process?.versions?.node) "
    } else {
        ""
    };
    let loader = format!(
        "{}{}\n",
        guard,
        crate::js_instrumenter::runtime_loader(&runtime_specifier(relative, "bootstrap.cjs"))
    );
    let offset = output.code[..found]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let line = output.code[..offset].matches('\n').count();
    edit_mappings(&mut output.map, |mappings| {
        let mut lines: Vec<&str> = mappings.split(';').collect();
        if line <= lines.len() {
            lines.insert(line, "");
        }
        Some(lines.join(";"))
    });
    move_authored(&mut output.map, &output.code, offset, 0, &loader);
    output.code.insert_str(offset, &loader);
}

/// Rewrite the `mappings` of an instrumented file's map with what `edit`
/// makes of them; `edit` giving none drops the map. The instrumenter maps
/// every file it writes, as text, and nothing before these steps takes the
/// map away.
fn edit_mappings(map: &mut Option<serde_json::Value>, edit: impl FnOnce(&str) -> Option<String>) {
    const MAPPED: &str = "the instrumenter maps every file it writes";
    let mappings = map
        .as_mut()
        .and_then(|map| map.get_mut("mappings"))
        .expect(MAPPED);
    match edit(mappings.as_str().expect(MAPPED)) {
        Some(edited) => *mappings = serde_json::Value::String(edited),
        None => *map = None,
    }
}

/// The fields of a copy's map that say where its text is: the author's runs
/// (`x_supercovAuthored`: the copy's offset, the length and the source's
/// offset of each) and Supercov's texts in place of the author's
/// (`x_supercovReplaced`: the copy's offset and length, the source's offset
/// and length), with how many numbers each entry is, in UTF-16 units.
const LAYOUT_FIELDS: [(&str, usize); 2] = [("x_supercovAuthored", 3), ("x_supercovReplaced", 4)];

/// The copy's layout fields (`LAYOUT_FIELDS`) once `code` has `removed` bytes
/// at byte `at` replaced by `inserted`: an entry after the change moves with
/// it. A change inside the copy's text an entry places leaves the copy laid
/// out otherwise than the fields say, and they are dropped: readers of V8's
/// coverage then leave the file as V8 gave it.
fn move_authored(
    map: &mut Option<serde_json::Value>,
    code: &str,
    at: usize,
    removed: usize,
    inserted: &str,
) {
    if let Some(object) = map.as_mut().and_then(|map| map.as_object_mut()) {
        move_layout(object, code, at, removed, inserted);
    }
}

/// `move_authored` on the map's fields themselves.
fn move_layout(
    object: &mut serde_json::Map<String, serde_json::Value>,
    code: &str,
    at: usize,
    removed: usize,
    inserted: &str,
) {
    let units = |text: &str| text.encode_utf16().count() as u64;
    let start = units(&code[..at]);
    let end = start + units(&code[at..at + removed]);
    let delta = units(inserted) as i64 - (end - start) as i64;
    let moved = LAYOUT_FIELDS
        .iter()
        .filter_map(|(field, size)| {
            let entries = object.get(*field).and_then(serde_json::Value::as_array);
            entries.map(|entries| {
                (
                    field,
                    entries
                        .chunks(*size)
                        .map(|entry| {
                            let mut entry = entry
                                .iter()
                                .map(|value| value.as_u64().unwrap_or(0))
                                .collect::<Vec<_>>();
                            let [copy, length] = [entry[0], entry[1]];
                            if copy >= end {
                                entry[0] = (copy as i64 + delta) as u64;
                                Some(entry)
                            } else if copy + length <= start {
                                Some(entry)
                            } else {
                                None
                            }
                        })
                        .collect::<Option<Vec<_>>>(),
                )
            })
        })
        .collect::<Vec<_>>();
    if moved.iter().all(|(_, entries)| entries.is_some()) {
        moved.into_iter().for_each(|(field, entries)| {
            object.insert(
                (*field).into(),
                entries
                    .into_iter()
                    .flatten()
                    .flatten()
                    .collect::<Vec<_>>()
                    .into(),
            );
        });
    } else {
        remove_layout(object);
    }
}

/// The copy's layout fields gone from its map: the copy is no longer laid
/// out as they say.
fn remove_layout(object: &mut serde_json::Map<String, serde_json::Value>) {
    LAYOUT_FIELDS.iter().for_each(|(field, _)| {
        object.remove(*field);
    });
}

/// Every `from` in the copy written `to`, the map's later positions on each
/// such line moved by the difference: the helpers share their line with the
/// author's first code, which kept its columns only while the text before it
/// kept its length.
fn replace_keeping_map(output: &mut crate::js_instrumenter::CandidateOutput, from: &str, to: &str) {
    let delta = to.encode_utf16().count() as i64 - from.encode_utf16().count() as i64;
    // Per line of the copy, each replacement's column, in UTF-16 units.
    let mut moves: Vec<(u32, u32)> = Vec::new();
    for (line, text) in output.code.split('\n').enumerate() {
        let mut column = 0;
        let mut rest = text;
        while let Some(at) = rest.find(from) {
            column += rest[..at].encode_utf16().count() as u32;
            moves.push((line as u32, column));
            column += from.encode_utf16().count() as u32;
            rest = &rest[at + from.len()..];
        }
    }
    // The author's runs move with each replacement, the last first, so each
    // is placed by offsets the ones before it have not moved.
    let mut authored = output.map.clone();
    output
        .code
        .match_indices(from)
        .map(|(at, _)| at)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .for_each(|at| move_authored(&mut authored, &output.code, at, from.len(), to));
    // Supercov's own fields, moved: the map is rebuilt without them.
    let layout = authored
        .and_then(|map| map.as_object().cloned())
        .into_iter()
        .flatten()
        .filter(|(field, _)| field.starts_with("x_supercov"))
        .collect::<Vec<_>>();
    output.code = output.code.replace(from, to);
    let map = output
        .map
        .as_ref()
        .expect("the instrumenter maps every file it writes");
    let parsed = oxc_sourcemap::SourceMap::from_json_string(&map.to_string())
        .expect("the instrumenter's map parses");
    let tokens = parsed
        .get_tokens()
        .map(|token| {
            let (line, column) = (token.get_dst_line(), token.get_dst_col());
            let before = moves
                .iter()
                .filter(|(at_line, at)| *at_line == line && *at < column)
                .count() as i64;
            oxc_sourcemap::Token::new(
                line,
                (column as i64 + before * delta) as u32,
                token.get_src_line(),
                token.get_src_col(),
                token.get_source_id(),
                token.get_name_id(),
            )
        })
        .collect::<Vec<_>>();
    let moved = oxc_sourcemap::SourceMap::new(
        parsed.get_file().cloned(),
        parsed.get_names().cloned().collect(),
        parsed.get_source_root().map(str::to_string),
        parsed.get_sources().cloned().collect(),
        parsed
            .get_source_contents()
            .map(|content| content.cloned())
            .collect(),
        tokens.into_boxed_slice(),
        None,
    );
    let mut map: serde_json::Value =
        serde_json::from_str(&moved.to_json_string()).expect("a source map serializes");
    layout
        .into_iter()
        .for_each(|(field, value)| map[&field] = value);
    output.map = Some(map);
}

/// Sprockets reads a file's `//= require` and `//= link` directives only from
/// the comments it opens with, and stops at the first line of code. The
/// runtime and its bindings went above them, so a Rails app's
/// `app/assets/config/manifest.js` linked nothing and every page raised
/// "Asset `tailwind.css` was not declared to be precompiled". The directive
/// lines the source opens with go back to the top, and the map moves with
/// them so every other line stays where it was mapped.
fn keep_directives_first(source: &str, output: &mut crate::js_instrumenter::CandidateOutput) {
    let mut directives = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("//=") {
            directives.push(line);
        } else if !(trimmed.is_empty() || trimmed.starts_with("//")) {
            break;
        }
    }
    if directives.is_empty() {
        return;
    }
    let lines = output.code.split('\n').collect::<Vec<_>>();
    let mut moved = Vec::new();
    let mut from = 0;
    // Each directive, in order, where the instrumented code has it.
    let found = directives.iter().try_for_each(|directive| {
        let index = lines[from..].iter().position(|line| line == directive)?;
        moved.push(from + index);
        from += index + 1;
        Some(())
    });
    if found.is_none() {
        return;
    }
    if moved
        .iter()
        .enumerate()
        .all(|(position, index)| position == *index)
    {
        return;
    }
    let reorder = |items: Vec<&str>| -> Vec<String> {
        let mut first = moved
            .iter()
            .map(|index| items[*index].to_owned())
            .collect::<Vec<_>>();
        first.extend(
            items
                .iter()
                .enumerate()
                .filter(|(index, _)| !moved.contains(index))
                .map(|(_, item)| (*item).to_owned()),
        );
        first
    };
    // Segments are encoded relative to the one before, so a line that carries
    // any cannot move without re-encoding the map. A directive is a comment
    // and carries none; a map where one does is dropped, not left wrong.
    edit_mappings(&mut output.map, |mappings| {
        let mut segments = mappings.split(';').collect::<Vec<_>>();
        segments.resize(segments.len().max(lines.len()), "");
        moved
            .iter()
            .all(|index| segments[*index].is_empty())
            .then(|| reorder(segments).join(";"))
    });
    // The author's directive lines move: the copy is no longer laid out as
    // its runs say.
    if let Some(map) = output.map.as_mut().and_then(|map| map.as_object_mut()) {
        remove_layout(map);
    }
    output.code = reorder(lines).join("\n");
}

/// The runtime's body as each file that needs its own copy carries it:
/// without its comments and spacing. A browser loads every directly served
/// file, so a page of 47 files fetched 47 copies, 3.9 MB, at each test's fresh
/// context. The source as written when it cannot be parsed.
fn compact_runtime(runtime_source: &str) -> String {
    let Some(export_start) = runtime_source.rfind("\nexport {") else {
        return runtime_source.to_owned();
    };
    let body = &runtime_source[..export_start];
    let allocator = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, body, oxc_span::SourceType::mjs()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return runtime_source.to_owned();
    }
    let options = oxc_codegen::CodegenOptions {
        minify: true,
        comments: oxc_codegen::CommentOptions::disabled(),
        ..oxc_codegen::CodegenOptions::default()
    };
    let compact = oxc_codegen::Codegen::new()
        .with_options(options)
        .build(&parsed.program)
        .code;
    format!("{compact}{}", &runtime_source[export_start..])
}

/// Where the declaration of a file's first helper starts: `<name> =
/// <global>.mcdcBegin`, or, in TypeScript, `<name>: typeof import("…")
/// .mcdcBegin = <global>.mcdcBegin`. With `typed` false, only the first.
fn helper_declaration(code: &str, name: &str, global: &str, typed: bool) -> Option<usize> {
    // Spaced as the code generator prints it or as the copy of the author's
    // text inserts it, on one line: `h = g.mcdcBegin` or `h=g.mcdcBegin`.
    let value = format!("={global}.mcdcBegin");
    let unspaced = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let mut from = 0;
    while let Some(found) = code[from..].find(name) {
        let at = from + found;
        let rest = &code[at + name.len()..];
        let declared = unspaced(rest.split([',', ';', '\n']).next().unwrap_or_default());
        if declared == value || (typed && declared.starts_with(':') && declared.ends_with(&value)) {
            return Some(at);
        }
        from = at + name.len();
    }
    None
}

/// Whether the project builds images: a Dockerfile or a compose file at its
/// root or one directory down. Its code may run where no preload reaches.
pub fn builds_images(root: &Path) -> bool {
    let named = |directory: &Path| {
        fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                name == "dockerfile"
                    || name.ends_with(".dockerfile")
                    || name.starts_with("dockerfile.")
                    || matches!(
                        name.as_str(),
                        "compose.yaml"
                            | "compose.yml"
                            | "docker-compose.yaml"
                            | "docker-compose.yml"
                    )
            })
    };
    named(root)
        || fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                fs::file_type(&entry).is_ok_and(|kind| kind.is_dir())
                    && !entry.file_name().to_string_lossy().starts_with('.')
                    && entry.file_name() != "node_modules"
                    && named(&entry.path())
            })
}

const SHARED_BROWSER_RUNTIME: &str = "browser-runtime.mjs";

/// The shared fallback runtime: what the inline copy runs, once per page. In
/// Node the preload and the bootstrap loader install the runtime with the
/// run's settings, and this module, evaluated before a source's own body,
/// would come first, so there it does nothing.
fn shared_browser_runtime_source(runtime_source: &str) -> String {
    let export_start = runtime_source
        .rfind("\nexport {")
        .expect("the runtime lists its exports");
    format!(
        "if (!globalThis.process?.versions?.node) (() => {{ if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {{\n{}\n}} if (globalThis.__supercovRuntime == null) globalThis.__supercovRuntime = globalThis.__SUPERCOV_DIRECT_RUNTIME__; }})();\n",
        &runtime_source[..export_start]
    )
}

/// The sources Next.js bundles: those whose nearest `package.json` depends
/// on `next`, outside the `public/` it serves as they are. Only a bundled
/// module may import the shared browser runtime: a server that sends files
/// as they are cannot reach `.supercov/node_modules`, and a page whose
/// module failed to import ran none of its code.
fn next_bundled_sources(workspace: &Path, files: &[String]) -> BTreeSet<String> {
    let mut manifests: BTreeMap<PathBuf, Option<bool>> = BTreeMap::new();
    let mut bundled = BTreeSet::new();
    for file in files {
        let path = Path::new(file);
        // The nearest directory with a manifest, and whether it is a Next
        // app's; none when no directory up to the project's has one.
        let nearest = path.ancestors().skip(1).find_map(|current| {
            manifests
                .entry(current.to_path_buf())
                .or_insert_with(|| {
                    std::fs::read_to_string(workspace.join(current).join("package.json"))
                        .ok()
                        .map(|text| {
                            serde_json::from_str(&text).is_ok_and(|manifest| {
                                crate::source_discovery::depends_on_next(&manifest)
                            })
                        })
                })
                .map(|next| (current, next))
        });
        if let Some((app, true)) = nearest
            && !path
                .strip_prefix(app)
                .is_ok_and(|below| below.starts_with("public"))
        {
            bundled.insert(file.clone());
        }
    }
    bundled
}

/// Whether a source is an ES module, which can import the shared runtime.
fn is_es_module(path: &Path, code: &str) -> bool {
    match path.extension().and_then(|value| value.to_str()) {
        Some("mjs" | "mts") => true,
        Some("cjs" | "cts") => false,
        // A statement that starts with an `import` or `export` declaration,
        // at a line's start or after Supercov's statements inserted before
        // the author's first (`var h=g.mcdcBegin;import{one}from"./one"`),
        // spaced as the author wrote it or not. `import(` and `import.meta`
        // are expressions.
        _ => code.lines().flat_map(|line| line.split(';')).any(|line| {
            let line = line.trim_start();
            ["import", "export"].iter().any(|keyword| {
                line.strip_prefix(keyword).is_some_and(|rest| {
                    rest.chars().next().is_some_and(|next| {
                        !(next.is_alphanumeric()
                            || next == '_'
                            || next == '$'
                            || next == '('
                            || next == '.')
                    })
                })
            })
        }),
    }
}

fn bootstrap_runtime(
    output: &mut crate::js_instrumenter::CandidateOutput,
    runtime_source: &str,
    browser_suite: bool,
    images: bool,
    shared: Option<&str>,
) {
    let Some(binding) = output.runtime.as_ref() else {
        return;
    };
    // Browser sources can run without the preload, as can a server or build
    // inside an image. TypeScript helpers carry type annotations, so these
    // paths must recognize both typed and untyped declarations.
    let Some(found) = helper_declaration(
        &output.code,
        &binding.mcdc_begin,
        "globalThis.__supercovRuntime",
        images || browser_suite,
    )
    .or_else(|| {
        browser_suite
            .then(|| {
                helper_declaration(
                    &output.code,
                    &binding.mcdc_begin,
                    "globalThis.__SUPERCOV_DIRECT_RUNTIME__",
                    true,
                )
            })
            .flatten()
    }) else {
        return;
    };
    // Supercov's own runtime ends by listing what it exports.
    let export_start = runtime_source
        .rfind("\nexport {")
        .expect("the runtime lists its exports");
    let offset = output.code[..found]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let prelude = match shared {
        Some(specifier) => format!("import {specifier:?};\n"),
        None => format!(
            "(() => {{ if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {{\n{}\n}} if (globalThis.__supercovRuntime == null) globalThis.__supercovRuntime = globalThis.__SUPERCOV_DIRECT_RUNTIME__; }})();\n",
            &runtime_source[..export_start]
        ),
    };
    let line = output.code[..offset].matches('\n').count();
    let added = prelude.matches('\n').count();
    edit_mappings(&mut output.map, |mappings| {
        let mut lines: Vec<&str> = mappings.split(';').collect();
        if line <= lines.len() {
            lines.splice(line..line, std::iter::repeat_n("", added));
        }
        Some(lines.join(";"))
    });
    move_authored(&mut output.map, &output.code, offset, 0, &prelude);
    output.code.insert_str(offset, &prelude);
}

/// A configuration's path in the project. The run's integrity refused one
/// outside it, a path the run cannot copy.
fn within_project<'a>(project: &CoverageProject, path: &'a Path) -> &'a Path {
    path.strip_prefix(&project.root)
        .expect("the run's integrity refused a configuration outside the project")
}

fn relocated_project_file(
    workspace: &Path,
    project: &CoverageProject,
    source: Option<&PathBuf>,
) -> Option<PathBuf> {
    let source = source?;
    Some(workspace.join(within_project(project, source)))
}

fn write_vitest_config(
    workspace: &Path,
    project: &CoverageProject,
    generated: &Path,
) -> Result<PathBuf, JavascriptFrontendError> {
    let path = generated.join("vitest.config.mjs");
    let original = relocated_project_file(workspace, project, project.vitest_config.as_ref())
        .map(|path| path.display().to_string());
    let original = serde_json::to_string(&original).expect("plain data serializes");
    let source = format!(
        "import {{ createRequire }} from 'node:module';\n\
         import {{ pathToFileURL }} from 'node:url';\n\
         // Resolve from the actual runner and original configuration, whose\n\
         // package may be nested and have no dependencies hoisted to the root.\n\
         // Resolving through Vitest's real entry also supports strict pnpm.\n\
         const discoveredConfig = {original};\n\
         // Node's own, which Vite does not rewrite: it bundles a config with\n\
         // all it imports by name on every run, and its `runner` loader runs\n\
         // what one imports as an ES module, CommonJS too.\n\
         const supercovImport = new Function('url', 'return import(url)');\n\
         const supercovRequire = createRequire(import.meta.url);\n\
         const supercovLoadVite = async () => {{\n\
           const originalPath = process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG || discoveredConfig;\n\
           const anchors = [process.argv[1], originalPath].filter(Boolean);\n\
           const resolvers = [...anchors.map(file => createRequire(resolve(file))), supercovRequire];\n\
           for (const from of resolvers) {{\n\
             let entry;\n\
             try {{\n\
               entry = createRequire(from.resolve('vitest')).resolve('vite');\n\
             }} catch {{\n\
               try {{ entry = from.resolve('vite'); }} catch {{ continue; }}\n\
             }}\n\
             // Initialization errors belong to this dependency; do not hide\n\
             // them by falling back to another installed version.\n\
             return await supercovImport(pathToFileURL(entry).href);\n\
           }}\n\
           // A specifier the config's bundler cannot read: a literal one is\n\
           // reported as unresolved on every run where only Vitest's own\n\
           // copy of Vite is installed, though this line never runs there.\n\
           const supercovVite = 'vite';\n\
           return await import(supercovVite);\n\
         }};\n\
         // Strong mutation (`supercov runs <id> mutants test`): the strong\n\
         // setup file switches each test file's mutant on, and the strong\n\
         // reporter runs the plan in stages instead of one run.\n\
         const supercovStrong = Boolean(process.env.SUPERCOV_STRONG_PLAN);\n\
         const {{ default: SupercovReporter }} = await supercovImport(new URL(supercovStrong ? './node_modules/vitestStrongReporter.mjs' : './node_modules/vitestReporter.mjs', import.meta.url).href);\n\
         const {{ supercovBrowserCommands }} = await supercovImport(new URL('./vitestCommands.mjs', import.meta.url).href);\n\
         const viteNamespace = await supercovLoadVite();\n\
         import {{ resolve }} from 'node:path';\n\
         const supercovNodeSetup = supercovStrong ? 'vitestStrong.mjs' : 'vitest.mjs';\n\
         const vite = viteNamespace.default ?? viteNamespace;\n\
         const {{ loadConfigFromFile, mergeConfig }} = vite;\n\
         // Browser Mode runs the test file in the browser, so the node setup --\n\
         // which reaches node:fs to write evidence -- cannot load there. Vite\n\
         // externalises it and the suite fails before collecting a test.\n\
         const supercovBrowserMode = (config) => Boolean(config?.test?.browser?.enabled);\n\
         const supercovSetupFile = (config) =>\n\
           supercovBrowserMode(config)\n\
             ? '.supercov/node_modules/vitestBrowser.mjs'\n\
             : `.supercov/node_modules/${{supercovNodeSetup}}`;\n\
         // Evidence leaves the browser over Vitest's own command channel, so\n\
         // the command is registered only for the mode that uses it.\n\
         const supercovBrowserTest = (config) =>\n\
           supercovBrowserMode(config)\n\
             ? {{ browser: {{ commands: supercovBrowserCommands(process.cwd()) }} }}\n\
             : {{}};\n\
         // Child projects do not inherit root setupFiles. Resolve each project's\n\
         // environment after Vitest has loaded file/glob/inline configs and\n\
         // applied --project, preserving the runner's own config semantics.\n\
         const configureProjects = (projects) => {{\n\
           const nodeSetup = resolve(process.cwd(), `.supercov/node_modules/${{supercovNodeSetup}}`);\n\
           const browserSetup = resolve(process.cwd(), '.supercov/node_modules/vitestBrowser.mjs');\n\
           for (const project of projects ?? []) {{\n\
             const test = project.config;\n\
             const browser = Boolean(test.browser?.enabled);\n\
             const setup = browser ? browserSetup : nodeSetup;\n\
             test.setupFiles = [setup, ...(test.setupFiles ?? []).filter(file => file !== nodeSetup && file !== browserSetup)];\n\
             test.maxConcurrency = 1;\n\
             if (browser) {{\n\
               const commands = supercovBrowserCommands(process.cwd());\n\
               test.browser.commands = {{ ...test.browser.commands, ...commands }};\n\
               // Browser instances can already exist when reporters initialize.\n\
               // Their parent generates the browser command exports.\n\
               const server = project.browser?.parent ?? project.browser;\n\
               if (server?.commands) Object.assign(server.commands, commands);\n\
             }}\n\
           }}\n\
         }};\n\
         // Vitest's coverage measures the instrumented copy, probes included:\n\
         // a suite at 100% read 87.5% of branches, and autoUpdate would write\n\
         // what it measured into this file. Coverage is still collected and\n\
         // reported (see register.mjs). Vitest 0.x kept thresholds in coverage.\n\
         const supercovThresholdKeys = ['thresholds', 'lines', 'functions', 'branches', 'statements', 'perFile', '100', 'thresholdAutoUpdate'];\n\
         const supercovSkipCoverageThresholds = (coverage) => {{\n\
           const configured = supercovThresholdKeys.filter((key) => coverage?.[key] !== undefined);\n\
           for (const key of configured) delete coverage[key];\n\
           const collecting = coverage?.enabled === true ||\n\
             process.argv.some((argument) => /^--coverage(?:\\.enabled)?(?:=true)?$/.test(argument));\n\
           if (configured.length && collecting) process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__?.('Vitest');\n\
         }};\n\
         export default async function supercovVitestConfig(env) {{\n\
           const originalPath = process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG || discoveredConfig;\n\
           // By the loader the command names, as Vitest loaded this one.\n\
           const loaded = originalPath ? await loadConfigFromFile(env, originalPath, process.cwd(), undefined, undefined, process.__SUPERCOV_VITEST_CONFIG_LOADER__) : undefined;\n\
           const config = mergeConfig(loaded?.config ?? {{}}, {{\n\
             cacheDir: resolve(process.cwd(), '.supercov/vitest-cache'),\n\
             test: {{ setupFiles: [resolve(process.cwd(), supercovSetupFile(loaded?.config))], maxConcurrency: 1, ...supercovBrowserTest(loaded?.config) }},\n\
           }});\n\
           supercovSkipCoverageThresholds(config.test?.coverage);\n\
           const configuredReporters = loaded?.config?.test?.reporters;\n\
           config.test ??= {{}};\n\
           config.test.reporters = supercovStrong\n\
             ? [new SupercovReporter(configureProjects)]\n\
             : configuredReporters\n\
             ? [...(Array.isArray(configuredReporters) ? configuredReporters : [configuredReporters]), new SupercovReporter(configureProjects)]\n\
             : [\n\
                 'default',\n\
                 // Vitest adds this one where the config names no reporter.\n\
                 ...(process.env.GITHUB_ACTIONS === 'true' ? ['github-actions'] : []),\n\
                 new SupercovReporter(configureProjects),\n\
               ];\n\
           return config;\n\
         }}\n"
    );
    atomic_write(&path, source.as_bytes())?;
    Ok(path)
}

/// The collector imports `@playwright/test` from Supercov's directory at the
/// copy's root, which finds the package only where the root or a directory
/// above it has it. A project whose Playwright is installed beside its config
/// alone (`e2e/node_modules`), measured from its root because its server is
/// built there, failed in every worker ("Cannot find package
/// '@playwright/test'"). The package found from the config's directory is
/// linked into Supercov's own: Node loads it by its real path, so the
/// collector and the tests share one Playwright.
fn link_playwright_package(workspace: &Path, project: &CoverageProject, runtime_directory: &Path) {
    if project.playwright_module != "@playwright/test" {
        return;
    }
    let package = |directory: &Path| directory.join("node_modules/@playwright/test");
    if workspace
        .ancestors()
        .any(|directory| package(directory).is_dir())
    {
        return;
    }
    let Some(config) = project.playwright_config.as_ref() else {
        return;
    };
    let config = workspace.join(within_project(project, config));
    let directory = config.parent().expect("a joined path has a parent");
    let Some(found) = directory
        .ancestors()
        .take_while(|candidate| candidate.starts_with(workspace))
        .map(package)
        .find(|candidate| candidate.is_dir())
    else {
        return;
    };
    let scope = runtime_directory.join("@playwright");
    if fs::create_dir_all(&scope).is_ok() {
        let _ = crate::workspace::create_link(&found, &scope.join("test"), true);
    }
}

fn configure_playwright_runtime(
    generated: &Path,
    project: &CoverageProject,
) -> Result<(), JavascriptFrontendError> {
    let adapter_path = generated.join("playwright.mjs");
    let mut adapter =
        fs::read_to_string(&adapter_path).map_err(|source| io_error(&adapter_path, source))?;
    adapter = adapter
        .replace("__SUPERCOV_PLAYWRIGHT_MODULE__", &project.playwright_module)
        .replace(
            "__SUPERCOV_PLAYWRIGHT_TEST_EXPORT__",
            &project.playwright_test_export,
        )
        // Baked in rather than read from the environment alone: pooled
        // runners execute Playwright inside VMs whose environment the host
        // cannot reach, while the generated file rides the workspace mount.
        .replace(
            "__SUPERCOV_PHASE_TIMING__",
            if std::env::var("SUPERCOV_PHASE_TIMING").as_deref() == Ok("1") {
                "1"
            } else {
                "0"
            },
        );
    if project.playwright_module != "@playwright/test" {
        // A facade module exports the project's whole test API, not just the
        // Playwright surface: its full export set must flow through the shim,
        // with only the interception points (`test`, `expect`, the discovered
        // test export) shadowed by the shim's own declarations. The discovered
        // per-name re-exports below stay as a fallback for CommonJS facades,
        // where `export *` only forwards statically detectable names.
        let facade = serde_json::to_string(&project.playwright_module)
            .expect("serializing a module specifier cannot fail");
        adapter = adapter.replace(
            "export * from \"@playwright/test\";",
            &format!("export * from {facade};"),
        );
    }
    let mut exports = Vec::new();
    if project.playwright_test_export != "test" {
        exports.push(format!(
            "export {{ instrumentedTest as {} }};",
            project.playwright_test_export
        ));
    }
    exports.extend(
        project
            .playwright_exports
            .iter()
            .filter(|name| {
                name.as_str() != "test"
                    && name.as_str() != "expect"
                    && *name != &project.playwright_test_export
            })
            .map(|name| {
                let encoded = serde_json::to_string(name)
                    .expect("serializing a JavaScript export name cannot fail");
                format!("export const {name} = __supercovAdapterExport(adapter[{encoded}]);")
            }),
    );
    adapter = adapter.replace("/*__SUPERCOV_ADAPTER_EXPORTS__*/", &exports.join("\n"));
    atomic_write(&adapter_path, adapter.as_bytes())?;

    let hooks_path = generated.join("moduleHooks.cjs");
    let hooks = fs::read_to_string(&hooks_path)
        .map_err(|source| io_error(&hooks_path, source))?
        .replace("__SUPERCOV_PLAYWRIGHT_MODULE__", &project.playwright_module);
    atomic_write(&hooks_path, hooks.as_bytes())
}

fn write_playwright_config(
    workspace: &Path,
    project: &CoverageProject,
    generated: &Path,
) -> Result<PathBuf, JavascriptFrontendError> {
    let path = generated.join("playwright.config.mjs");
    let original = relocated_project_file(workspace, project, project.playwright_config.as_ref());
    let original_import = if let Some(original) = &original {
        // Relocated into the workspace by `relocated_project_file`.
        let relative = original
            .strip_prefix(workspace)
            .expect("a relocated file is in the workspace")
            .to_string_lossy()
            .replace('\\', "/");
        let specifier =
            serde_json::to_string(&format!("../{relative}")).expect("plain data serializes");
        // Playwright requires a config that is CommonJS and imports one that
        // is a module. Importing a TypeScript config of a package without
        // `"type": "module"` left its `import` statements in a module Node
        // then ran as CommonJS ("Cannot use import statement outside a
        // module", Playwright 1.60 on Node 24), so the wrapper loads the
        // config the way Playwright itself would.
        format!(
            "import {{ existsSync, readFileSync }} from 'node:fs';\n\
             import {{ createRequire }} from 'node:module';\n\
             const originalFile = fileURLToPath(new URL({specifier}, import.meta.url));\n\
             const originalIsModule = (() => {{\n\
               if (/\\.m[jt]s$/.test(originalFile)) return true;\n\
               if (/\\.c[jt]s$/.test(originalFile)) return false;\n\
               for (let folder = dirname(originalFile); ; folder = dirname(folder)) {{\n\
                 const manifest = resolve(folder, 'package.json');\n\
                 if (existsSync(manifest)) {{\n\
                   try {{ return JSON.parse(readFileSync(manifest, 'utf8')).type === 'module'; }} catch {{ return false; }}\n\
                 }}\n\
                 if (dirname(folder) === folder) return false;\n\
               }}\n\
             }})();\n\
             // A library the config calls can look for the config where the\n\
             // command says it is (playwright-bdd keeps its generated specs\n\
             // beside it): Playwright has read its arguments, and they name\n\
             // the project's own again.\n\
             const configArgument = process.argv.lastIndexOf(process.env.SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG);\n\
             if (configArgument > 2 && process.argv[configArgument - 1] === '--config') process.argv[configArgument] = originalFile;\n\
             const original = originalIsModule\n\
               ? (await import(pathToFileURL(originalFile).href)).default\n\
               : createRequire(import.meta.url)(originalFile);\n"
        )
    } else {
        "const original = {};\n".into()
    };
    // A TypeScript config in a CommonJS package is transpiled to CommonJS and
    // imported here as its module namespace, `{ __esModule: true, default }`,
    // not as the config. Spreading the namespace lost `testDir`, `use` and
    // `webServer`, and Playwright found no tests. Only an explicitly marked
    // namespace is unwrapped; a config that merely has a `default` key is not.
    let source = format!(
        "import './node_modules/register.mjs';\n\
         import {{ dirname, isAbsolute, relative, resolve }} from 'node:path';\n\
         import {{ fileURLToPath, pathToFileURL }} from 'node:url';\n\
         {original_import}\
         const configExport = original && original.__esModule === true && Object.prototype.hasOwnProperty.call(original, 'default') ? original.default : original;\n\
         const resolvedValue = typeof configExport === 'function' ? await configExport({{ command: 'test', mode: 'test' }}) : configExport;\n\
         const resolved = resolvedValue ?? {{}};\n\
         const runtimeProjectRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');\n\
         const originalDirectory = resolve(runtimeProjectRoot, {});
         const sourceProjectRoot = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;\n\
         const runtimePath = value => {{\n\
           if (!value) return value;\n\
           const absolute = isAbsolute(value) ? value : resolve(originalDirectory, value);\n\
           const local = relative(runtimeProjectRoot, absolute);\n\
           if (local === '' || (!local.startsWith('..') && !isAbsolute(local))) return absolute;\n\
           if (sourceProjectRoot) {{\n\
             const sourceLocal = relative(sourceProjectRoot, absolute);\n\
             if (sourceLocal === '' || (!sourceLocal.startsWith('..') && !isAbsolute(sourceLocal))) return resolve(runtimeProjectRoot, sourceLocal);\n\
           }}\n\
           throw new Error('Supercov refuses a Playwright output/cwd outside the isolated project: ' + absolute);\n\
         }};\n\
         const normalizeWebServer = server => server ? ({{ ...server, cwd: runtimePath(server.cwd ?? originalDirectory) }}) : server;\n\
         // How the configuration resolved, for a later merge: a run of new
         // tests with settings of their own is added to this one only where
         // nothing that decides what a test does changed. Paths inside the
         // copy are written relative to it; every run has a copy of its own.
         if (process.env.SUPERCOV_EVIDENCE_DIR && process.env.TEST_WORKER_INDEX === undefined) {{\n\
           try {{\n\
             const {{ mkdirSync, renameSync, writeFileSync }} = await import('node:fs');\n\
             const seen = new WeakSet();\n\
             let text = JSON.stringify(resolved, (key, value) => {{\n\
               if (typeof value === 'function' || value instanceof RegExp) return String(value);\n\
               if (value && typeof value === 'object') {{ if (seen.has(value)) return undefined; seen.add(value); }}\n\
               return value;\n\
             }});\n\
             for (const root of [runtimeProjectRoot, sourceProjectRoot].filter(Boolean)) text = text.split(JSON.stringify(root).slice(1, -1)).join('.');\n\
             const directory = resolve(process.cwd(), process.env.SUPERCOV_EVIDENCE_DIR);\n\
             mkdirSync(directory, {{ recursive: true }});\n\
             const file = resolve(directory, 'playwright-configuration.json');\n\
             writeFileSync(`${{file}}.${{process.pid}}`, text);\n\
             renameSync(`${{file}}.${{process.pid}}`, file);\n\
           }} catch {{}}\n\
         }}\n\
         // Playwright looks for tests beside the config that names none,\n\
         // and this one is in `.supercov`: the original's directory is it.\n\
         const normalized = {{ ...resolved,\n\
           testDir: runtimePath(resolved.testDir ?? originalDirectory),\n\
           outputDir: runtimePath(resolved.outputDir),\n\
           snapshotDir: runtimePath(resolved.snapshotDir),\n\
           projects: resolved.projects?.map(project => ({{ ...project, testDir: runtimePath(project.testDir), outputDir: runtimePath(project.outputDir), snapshotDir: runtimePath(project.snapshotDir) }})),\n\
           webServer: Array.isArray(resolved.webServer) ? resolved.webServer.map(normalizeWebServer) : normalizeWebServer(resolved.webServer),\n\
         }};\n\
         const configuredReporters = normalized.reporter;\n\
         const reporters = configuredReporters\n\
           ? (typeof configuredReporters === 'string' ? [[configuredReporters]] : (Array.isArray(configuredReporters[0]) ? configuredReporters : [configuredReporters]))\n\
           : [['list']];\n\
         const coverageReporter = resolve(runtimeProjectRoot, '.supercov/node_modules/playwrightReporter.mjs');\n\
         // Strong mutation (`supercov runs <id> mutants test`): the plan runs as\n\
         // repetitions of each test, each with its own mutant, and the strong\n\
         // reporter turns their outcomes into verdicts.\n\
         const supercovStrong = Boolean(process.env.SUPERCOV_STRONG_PLAN);\n\
         export default supercovStrong\n\
           ? (await import('./node_modules/playwrightStrong.mjs')).strongConfig(normalized, runtimeProjectRoot, resolve(runtimeProjectRoot, '.supercov/node_modules/playwrightStrongReporter.mjs'))\n\
           : {{ ...normalized, reporter: [...reporters, [coverageReporter]] }};\n",
        // Relative to the copy, as it is seen from where the config runs: a
        // test runner `docker exec` starts in a container the copy is mounted
        // into sees it elsewhere, and found no tests in the host's path.
        serde_json::to_string(
            &original
                .as_ref()
                .and_then(|path| path.parent())
                .unwrap_or(workspace)
                .strip_prefix(workspace)
                .expect("a relocated file is in the workspace")
                .to_string_lossy()
                .replace('\\', "/")
        )
        .expect("plain data serializes")
    );
    atomic_write(&path, source.as_bytes())?;
    Ok(path)
}

fn write_vitest_commands(generated: &Path) -> Result<(), JavascriptFrontendError> {
    let adapter = "import { appendFileSync, mkdirSync, readFileSync } from 'node:fs';\n\
import { relative, resolve, sep } from 'node:path';\n\
import { atomicWriteFileSync } from './node_modules/atomic.cjs';\n\
import { inferTestProvenance } from './node_modules/provenance.cjs';\n\
// Browser Mode runs the test file in the browser, where none of this is\n\
// reachable: no node:fs to write evidence, no project root to relativise a\n\
// path against, no env to read. Vitest's own browser command channel carries\n\
// what the browser observed to node, which completes the same payload the node\n\
// setup writes -- so one contract keeps one implementation. The command is\n\
// awaited as part of the test, and node learns the test file from Vitest\n\
// rather than from the browser realm, which cannot be trusted to name it.\n\
const supercovEvidenceSuffix = /^[A-Za-z0-9._-]+$/;\n\
export function supercovBrowserCommands(root) {\n\
  return {\n\
    __supercovEvidence(context, payload, suffix) {\n\
      const evidenceDirectory = process.env['SUPERCOV_EVIDENCE_DIR'];\n\
      if (!evidenceDirectory) return;\n\
      // A suffix names one directory under the evidence directory. Anything\n\
      // else is refused rather than resolved, so a malformed one cannot send\n\
      // the write outside the directory it is supposed to stay in.\n\
      if (typeof suffix !== 'string' || !supercovEvidenceSuffix.test(suffix))\n\
        throw new Error('Supercov refused an unusable evidence suffix: ' + suffix);\n\
      const absolute = context.testPath;\n\
      const testFile = absolute ? relative(root, absolute).split(sep).join('/') : undefined;\n\
      const projectName = payload.projectName ?? context.project?.name;\n\
      delete payload.projectName;\n\
      // The browser has no environment to read, so the run identity is stamped\n\
      // here rather than sent from a realm that cannot know it.\n\
      const runId = process.env['SUPERCOV_RUN_ID'];\n\
      if (runId && payload.scope) payload.scope.runId = runId;\n\
      const complete = Object.assign({}, payload, testFile ? { testFile } : {}, {\n\
        provenance: inferTestProvenance({\n\
          runner: 'vitest',\n\
          file: testFile,\n\
          project: projectName,\n\
          explicitKind: process.env['SUPERCOV_TEST_KIND'],\n\
        }),\n\
      });\n\
      const directory = resolve(root, evidenceDirectory, suffix);\n\
      mkdirSync(directory, { recursive: true });\n\
      atomicWriteFileSync(resolve(directory, 'mcdc.json'), JSON.stringify(complete) + '\\n');\n\
    },\n\
    // A strong pass's job (strongJob.cjs): which mutant the browser switches\n\
    // on before the test file loads, and which of its tests run.\n\
    __supercovStrongJob(context) {\n\
      const path = process.env['SUPERCOV_STRONG_JOB'];\n\
      if (!path) return null;\n\
      const absolute = context.testPath;\n\
      return {\n\
        mutant: process.env['SUPERCOV_ACTIVE_MUTANT'] ?? '-',\n\
        file: absolute ? relative(root, absolute).split(sep).join('/') : undefined,\n\
        job: JSON.parse(readFileSync(path, 'utf8')),\n\
      };\n\
    },\n\
    // The mutant passed its hit limit in the browser, which can write nothing.\n\
    __supercovMutantTimeout(context, mutant) {\n\
      const results = process.env['SUPERCOV_STRONG_RESULTS'];\n\
      if (results) appendFileSync(results + '.timeouts.jsonl', JSON.stringify({ mutant, attemptId: null, pass: 'main' }) + '\\n');\n\
    },\n\
  };\n\
}\n";
    atomic_write(&generated.join("vitestCommands.mjs"), adapter.as_bytes())
}
/// Tracks the assertions of one file in the source scope that runs as its
/// author wrote it: the calls it made, once it was rewritten, or nothing for
/// a file left as written.
fn track_assertions(
    workspace: &Path,
    project: &CoverageProject,
    kept: &BTreeSet<String>,
    entry: &crate::source_discovery::SourceScopeEntry,
) -> Result<Option<usize>, JavascriptFrontendError> {
    // fault-site: javascript-frontend.track-assertions.project-relative
    let relative = project_relative(&entry.file)?;
    let path = workspace.join(relative);
    // fault-site: javascript-frontend.track-assertions.read-to-string
    let Ok(source) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    let capability_wrapper = (!project.source_files.contains(&entry.file))
        .then(|| runtime_specifier(relative, "capability.mjs"));
    let assertion_runtime = runtime_specifier(relative, "bootstrap.cjs");
    let instrumented = crate::fault::or("instrument-test", injected_instrumentation_error, || {
        crate::js_instrumenter::instrument_node_assertion_phases_with_runtime_imports(
            &source,
            &entry.file,
            std::slice::from_ref(&project.playwright_module),
            capability_wrapper.as_deref(),
            Some(&assertion_runtime),
            true,
        )
    });
    let output = match instrumented {
        Ok(output) => output,
        // A test file the parser rejects is left as written; its runner
        // reports it, and it has no assertions to track.
        Err(crate::js_instrumenter::CandidateError::Parse(_)) => return Ok(None),
        Err(source) => {
            return Err(JavascriptFrontendError::Instrument {
                file: entry.file.clone(),
                source,
            });
        }
    };
    if output.assertions == 0 && output.capability_imports == 0 {
        return Ok(None);
    }
    if !kept.contains(&entry.file) {
        write_authored(workspace, &entry.file, &source)?;
    }
    atomic_write(&path, output.code.as_bytes())?;
    Ok(Some(output.assertions))
}

/// What instrumenting one source gave: the file it wrote, or why it runs as
/// written.
enum InstrumentedSource {
    /// With the assertions it tracks; none where it runs as written.
    Measured(Box<crate::js_instrumenter::CandidateOutput>, Option<usize>),
    Unmeasured(CandidateLimitation),
}

/// The options every source of a run is instrumented with.
struct SourceInstrumentation<'a> {
    workspace: &'a Path,
    project: &'a CoverageProject,
    standalone_runtime: &'a str,
    browser_suite: bool,
    images: bool,
    next_bundled: &'a BTreeSet<String>,
}

/// Instruments `file` in the workspace and keeps its authored copy. Each
/// source is its own: nothing here reads or writes another's files.
fn instrument_source(
    options: &SourceInstrumentation,
    file: &String,
) -> Result<InstrumentedSource, JavascriptFrontendError> {
    let SourceInstrumentation {
        workspace,
        project,
        standalone_runtime,
        browser_suite,
        images,
        next_bundled,
    } = *options;
    // fault-site: javascript-frontend.instrument-source
    let relative = project_relative(file)?;
    let path = workspace.join(relative);
    let source = fs::read_to_string(&path).map_err(|source| io_error(&path, source))?;
    let capability_wrapper = runtime_specifier(relative, "capability.mjs");
    let elide = crate::typescript_imports::elides_type_imports(workspace, file);
    let instrumented = timed(&SETUP.instrument_ns, || {
        crate::fault::or("instrument-source", injected_instrumentation_error, || {
            let mut output =
                instrument_with_import_policy(&source, file, &capability_wrapper, elide)?;
            // A strong pass's file with no switch runs as written: the
            // instrumenter gives it back as it read it, with no runtime.
            if output.runtime.is_none() {
                return Ok((output, None));
            }
            let assertions = crate::js_instrumenter::track_measured_assertions(
                &mut output,
                &source,
                file,
                std::slice::from_ref(&project.playwright_module),
            )?;
            Ok((output, Some(assertions)))
        })
    });
    let (mut output, assertions) = match instrumented {
        Ok(output) => output,
        // A file the parser rejects runs as written: the suite may never
        // load it, and one that does fails there as it would without
        // Supercov. Nothing in it is measured, and the run says so.
        Err(
            error @ (crate::js_instrumenter::CandidateError::Parse(_)
            | crate::js_instrumenter::CandidateError::Internal(_)),
        ) => {
            let (id, reason) = match error {
                crate::js_instrumenter::CandidateError::Parse(messages) => (
                    "javascript-file-not-parsed",
                    format!(
                        "Supercov could not parse this file ({}); it runs as written and nothing in it is measured",
                        messages.join("; ")
                    ),
                ),
                // A bug in Supercov, kept to this file.
                other => (
                    "javascript-file-not-instrumented",
                    format!(
                        "Supercov hit {other} instrumenting this file, a bug to report; it runs as written and nothing in it is measured"
                    ),
                ),
            };
            let limitation = CandidateLimitation {
                id: format!("{id}#{file}"),
                kind: "source-scope".into(),
                file: file.clone(),
                line: 1,
                column: 0,
                source: String::new(),
                reason,
            };
            return Ok(InstrumentedSource::Unmeasured(limitation));
        }
        Err(source) => {
            return Err(JavascriptFrontendError::Instrument {
                file: file.clone(),
                source,
            });
        }
    };
    if assertions.is_none() {
        write_authored(workspace, file, &source)?;
        return Ok(InstrumentedSource::Measured(Box::new(output), None));
    }
    // A directly run TypeScript file names its helpers' types from the
    // runtime's declarations, which sit beside the runtime in the
    // workspace.
    if output
        .code
        .contains(crate::js_instrumenter::RUNTIME_TYPES_MODULE)
    {
        let specifier = runtime_specifier(relative, "runtime.mjs");
        replace_keeping_map(
            &mut output,
            crate::js_instrumenter::RUNTIME_TYPES_MODULE,
            &specifier,
        );
    }
    // Host processes need the settings-aware loader first; browser pages
    // and workers fall back to the embedded runtime when no preload exists.
    bootstrap_loader(&mut output, relative, browser_suite);
    let shared = (next_bundled.contains(file) && is_es_module(&path, &output.code))
        .then(|| runtime_specifier(relative, SHARED_BROWSER_RUNTIME));
    bootstrap_runtime(
        &mut output,
        standalone_runtime,
        browser_suite,
        images,
        shared.as_deref(),
    );
    keep_directives_first(&source, &mut output);
    // The command can compile TypeScript itself (`npm test` may begin
    // with `tsc`), and a probe's own code is not the project's to have
    // type-checked: the banner exempts the file, while what it exports
    // keeps the types it has in the source.
    if matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("ts" | "tsx" | "mts" | "cts")
    ) {
        let at = output.code.strip_prefix("#!").map_or(0, |rest| {
            rest.find('\n').map_or(output.code.len(), |end| end + 3)
        });
        move_authored(
            &mut output.map,
            &output.code,
            at,
            0,
            GENERATED_SOURCE_BANNER,
        );
        output.code = generated_source_banner(&output.code);
    }
    // Attach the instrumentation source map inline, pointed at the
    // ORIGINAL project file with the original text embedded. Node runs
    // with --enable-source-maps, and tsx/esbuild chain input maps, so
    // stack traces show the user's real path and line numbers instead
    // of instrumented workspace positions -- Supercov stays invisible
    // in errors. Without this the map was generated and then dropped.
    let (code, layout) = inline_instrumentation_map(
        &output.code,
        output.map.as_ref(),
        &project.root.join(file),
        &source,
    )
    .expect("the instrumenter gives every file a whole source map");
    write_authored(workspace, file, &source)?;
    atomic_write(
        &workspace
            .join(LAYOUT_DIRECTORY)
            .join(format!("{}.json", relative.display())),
        serde_json::Value::Object(layout).to_string().as_bytes(),
    )?;
    atomic_write(&path, code.as_bytes())?;
    Ok(InstrumentedSource::Measured(Box::new(output), assertions))
}

/// Prepare the complete JavaScript frontend inside an isolated workspace.
/// The source project is read only through the copied workspace inventory.
pub fn prepare_javascript_frontend(
    workspace: &Path,
    project: &CoverageProject,
    collector_id: &str,
    cache_key: &str,
) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
    let generated = workspace.join(".supercov");
    // Runtime code files live under a node_modules segment: Node attributes
    // stack frames from node_modules paths to dependency infrastructure, so
    // deprecation warnings the user's own run would suppress (Node's
    // isInsideNodeModules check) stay suppressed when Supercov's module
    // hooks are on the call path.
    let runtime_directory = generated.join("node_modules");
    timed(&SETUP.runtime_ns, || {
        copy_runtime(&runtime_directory, collector_id)
    })?;
    let configuration_started = Instant::now();
    configure_playwright_runtime(&runtime_directory, project)?;
    link_playwright_package(workspace, project, &runtime_directory);
    let playwright_config_path = write_playwright_config(workspace, project, &generated)?;
    let vitest_config_path = write_vitest_config(workspace, project, &generated)?;
    account(&SETUP.config_ns, configuration_started);

    let mut exclusions = Vec::new();
    let mut decisions = BTreeMap::new();
    let mut points = BTreeMap::new();
    let mut branches = BTreeMap::new();
    let mut limitations = BTreeMap::new();
    let mut probe_tables = BTreeMap::new();
    for limitation in &project.source_limitations {
        limitations.insert(limitation.id.clone(), limitation_from_source(limitation));
    }

    let runtime_path = runtime_directory.join("runtime.mjs");
    let standalone_runtime = compact_runtime(
        // fault-site: javascript-frontend.prepare-javascript-frontend
        &fs::read_to_string(&runtime_path).map_err(|source| io_error(&runtime_path, source))?,
    );
    // debug's karma bundles its sources with browserify and runs them in
    // Chrome, where nothing had installed the runtime: every file failed on
    // its first line ("reading 'mcdcBegin'"). An opaque child can start a
    // browser even when the measured command is a unit-test runner.
    let browser_suite = project.playwright_config.is_some() || project.browser_runner;
    let images = builds_images(workspace);
    // One copy of the browser fallback runtime that the ES modules Next.js
    // bundles import: a copy inlined in every source made a large app's
    // client JavaScript 12.8 MB instead of 4.8 MB.
    let next_bundled = if browser_suite {
        next_bundled_sources(workspace, &project.source_files)
    } else {
        BTreeSet::new()
    };
    if !next_bundled.is_empty() {
        let path = runtime_directory.join(SHARED_BROWSER_RUNTIME);
        atomic_write(
            &path,
            shared_browser_runtime_source(&standalone_runtime).as_bytes(),
        )?;
    }
    let mut authored = BTreeSet::new();
    configure_bun_preloads(workspace, &mut authored)?;
    let sources_started = Instant::now();
    // Every source on its own, spread over the cores: a project's sources were
    // instrumented one after another, most of a second of every run. Merged in
    // their order, so the manifest and the first error are as they were.
    let options = SourceInstrumentation {
        workspace,
        project,
        standalone_runtime: &standalone_runtime,
        browser_suite,
        images,
        next_bundled: &next_bundled,
    };
    let instrumented = crate::threads::parallel_map(&project.source_files, |file| {
        instrument_source(&options, file)
    });
    // Each file's mutants with their links, kept beside the manifest.
    let mut mutants = BTreeMap::new();
    let mut assertion_calls = 0;
    let mut rewritten = BTreeSet::new();
    for (file, instrumented) in project.source_files.iter().zip(instrumented) {
        let (output, assertions) = match instrumented? {
            InstrumentedSource::Measured(output, assertions) => (*output, assertions),
            InstrumentedSource::Unmeasured(limitation) => {
                limitations.insert(limitation.id.clone(), limitation);
                continue;
            }
        };
        authored.insert(file.clone());
        if let Some(assertions) = assertions {
            assertion_calls += assertions;
            rewritten.insert(file.as_str());
        }
        exclusions.extend(output.excluded_statements);
        if !output.mutants.is_empty() {
            mutants.insert(file.clone(), output.mutants);
        }
        for value in output.decisions {
            decisions.insert(value.id.clone(), value);
        }
        for value in output.points {
            points.insert(value.id.clone(), value);
        }
        for value in output.branches {
            branches.insert(value.id.clone(), value);
        }
        for value in output.coverage_limitations {
            limitations.insert(value.id.clone(), value);
        }
        // Only analysis leaves a source without one.
        let table = output
            .probe_table
            .expect("an instrumented source carries its probe table");
        probe_tables.insert(
            table.key,
            crate::coverage_report::ProbeTableIds {
                points: table.points,
                decisions: table.decisions,
                follows: table.follows,
            },
        );
    }
    account(&SETUP.sources_ns, sources_started);
    write_vitest_commands(&generated)?;

    let assertions_started = Instant::now();
    // The test files too, each on its own; a file's authored copy is kept
    // once, so one already kept as a source is not written again.
    let kept = &authored;
    let as_written = project
        .source_scope
        .entries
        .iter()
        .filter(|entry| !rewritten.contains(entry.file.as_str()))
        .collect::<Vec<_>>();
    let instrumented = crate::threads::parallel_map(&as_written, |entry| {
        track_assertions(workspace, project, kept, entry)
    });
    for (entry, instrumented) in as_written.into_iter().zip(instrumented) {
        if let Some(assertions) = instrumented? {
            authored.insert(entry.file.clone());
            assertion_calls += assertions;
        }
    }

    account(&SETUP.assertion_ns, assertions_started);

    let mut manifest = JavascriptManifest {
        decisions: decisions.into_values().collect(),
        points: points.into_values().collect(),
        branches: branches.into_values().collect(),
        limitations: limitations.into_values().collect(),
        scope: project.source_scope.clone(),
        probe_tables,
    };
    manifest.decisions.sort_by_key(|value| {
        (
            value.file.clone(),
            value.line,
            value.column,
            value.id.clone(),
        )
    });
    manifest.points.sort_by_key(|value| {
        (
            value.file.clone(),
            value.line,
            value.column,
            value.id.clone(),
        )
    });
    manifest.branches.sort_by_key(|value| {
        (
            value.file.clone(),
            value.line,
            value.column,
            value.id.clone(),
        )
    });
    manifest.limitations.sort_by_key(|value| {
        (
            value.file.clone(),
            value.line,
            value.column,
            value.id.clone(),
        )
    });

    atomic_write(
        &workspace.join(AUTHORED_LIST),
        &serde_json::to_vec(&authored).expect("plain data serializes"),
    )?;
    // The run archives this directory whole, each file by its name.
    let evidence = generated.join("frontend-evidence");
    atomic_write(
        &evidence.join("statement-exclusions.json"),
        &serde_json::to_vec(&exclusions).expect("plain data serializes"),
    )?;
    let mutants = if crate::js_instrumenter::mutants_enabled() {
        crate::mutant_list::MutantsFile::listed(
            crate::mutant_list::JAVASCRIPT,
            crate::js_mutants::MUTANT_SET,
            mutants,
        )
    } else {
        crate::mutant_list::MutantsFile {
            files: mutants,
            ..crate::mutant_list::MutantsFile::unlisted()
        }
    };
    atomic_write(
        &evidence.join("mutants.json"),
        &serde_json::to_vec(&mutants).expect("plain data serializes"),
    )?;
    let manifest_path = generated.join("manifest.json");
    let mut encoded = serde_json::to_vec_pretty(&manifest).expect("plain data serializes");
    encoded.push(b'\n');
    atomic_write(&manifest_path, &encoded)?;
    atomic_write(
        &generated.join("instrumentation-complete"),
        b"coverage-completeness-v2\n",
    )?;
    timed(&SETUP.cache_ns, || {
        write_javascript_frontend_cache(
            workspace,
            project,
            cache_key,
            images,
            assertion_calls,
            &authored,
        )
    })?;
    Ok(PreparedJavascriptFrontend {
        manifest,
        manifest_path,
        preload_path: generated.join("node_modules/register.mjs"),
        playwright_config_path,
        vitest_config_path,
        assertion_calls,
    })
}

/// The first lines of the runtime's declarations: the lint exemption, then the
/// mutants' probe helpers, whose types are not a plain value pass-through.
const RUNTIME_DECLARATIONS_HEAD: &str = concat!(
    "/* eslint-disable */\n",
    "export declare function compareV2(site: string, left: any, right: any, op: number): boolean;\n",
    // `+` is a string when either side is, `any` when either side is; the
    // other operators give a number, or a bigint for bigints.
    "export declare function arithV2<L, R>(site: string, left: L, right: R, op: number): 0 extends 1 & L ? any : 0 extends 1 & R ? any : L extends string ? string : R extends string ? string : L extends bigint ? bigint : number;\n",
    "export declare function assignV2<T>(site: string, current: any, value: T, op: number): T;\n",
    "export declare function methodV2<T>(site: string, receiver: T, method: string, arrow?: string, copy?: (...args: any[]) => unknown): T;\n",
    "export declare function valueV2<T>(site: string, value: T): T;\n",
    "export declare function trackV2<T>(file: unknown, base: number, keys: string[], value: T): T;\n",
    "export declare function resumeV2<T>(file: unknown, value: T): T;\n",
    "export declare function strongSlot(file: string): { a: number; h(): void };\n",
);

#[cfg(test)]
mod tests {
    fn frontend_fixture() -> (PathBuf, PathBuf, CoverageProject) {
        let source_root = temporary("faults-source");
        let workspace = temporary("faults-workspace");
        for root in [&source_root, &workspace] {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("test")).unwrap();
            fs::write(
                root.join("src/example.mjs"),
                "export function value(a, b) { if (a || b) return 1; return 0; }\n",
            )
            .unwrap();
            fs::write(
                root.join("test/example.test.mjs"),
                "import test from 'node:test';\nimport assert from 'node:assert';\nimport { value } from '../src/example.mjs';\ntest('v', () => assert.equal(value(1, 0), 1));\n",
            )
            .unwrap();
            fs::write(root.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        }
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        let project = discover_coverage_project(
            &source_root,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        (source_root, workspace, project)
    }

    fn prepare_and_reload(
        workspace: &Path,
        project: &CoverageProject,
    ) -> Result<(), JavascriptFrontendError> {
        prepare_javascript_frontend(workspace, project, "collector", "cache")?;
        let cache = read_javascript_frontend_cache(workspace, "cache")
            .ok_or(JavascriptFrontendError::UnsafeSourcePath("no cache".into()))?;
        // Each file of a new copy, which none has been restored to.
        for artifact in &cache.artifacts {
            std::fs::write(workspace.join(&artifact.path), "as copied").unwrap();
        }
        load_cached_javascript_frontend(workspace, &cache, UNIX_EPOCH).map(drop)
    }

    /// Preparing the frontend, and loading it back from its cache, refuse
    /// each step that fails: each directory made, each file read, written,
    /// renamed into place or removed, the runtime's own files read back, and
    /// a source or test path that is not the project's.
    #[test]
    fn preparing_and_reloading_the_frontend_refuse_each_step_that_fails() {
        // Each step failing at its own path, so a step added before it moves
        // the count and fails here instead of failing another step unseen.
        for (fault, path) in [
            // The directories made: the generated directory, the authored
            // copies, the copies' layout, the evidence, the cache.
            ("fs.create_dir_all@1", ".supercov/node_modules:"),
            ("fs.create_dir_all@2", ".authored/src:"),
            ("fs.create_dir_all@3", ".layout/src:"),
            ("fs.create_dir_all@5", ".supercov/frontend-evidence:"),
            ("fs.create_dir_all@6", ".supercov/frontend-cache-artifacts:"),
            // A file restored from the cache: written, the old one removed.
            ("fs.write@1", "-restore-"),
            ("fs.write@3", "-restore-"),
            ("fs.remove_file@1", "frontend-evidence/mutants.json:"),
            // Read for the cache: its marker, the manifest, an authored copy,
            // the runtime, a source.
            ("fs.read@1", "frontend-evidence/mutants.json:"),
            ("fs.read@2", "frontend-evidence/statement-exclusions.json:"),
            ("fs.read@3", "instrumentation-complete:"),
            ("fs.read@5", ".authored/src/example.mjs:"),
            ("fs.read@58", "node_modules/strongJestHost.mjs:"),
            // Read back to adapt: Playwright's runtime, the module hooks, a source.
            ("fs.read_to_string@1", "node_modules/playwright.mjs:"),
            ("fs.read_to_string@2", "node_modules/moduleHooks.cjs:"),
            ("fs.read_to_string@4", "/src/example.mjs:"),
            // Written atomically: made, written, renamed into place.
            ("fs.open_with@1", "-write-"),
            ("fs.write_all@1", "-write-"),
            ("fs.rename@1", "node_modules/package.json:"),
            ("fs.rename@53", "node_modules/strongVitestHost.mjs:"),
            ("fs.rename@55", "node_modules/tap.mjs:"),
        ] {
            let (source_root, workspace, project) = frontend_fixture();
            let prepared = crate::fault::during(fault, || prepare_and_reload(&workspace, &project));
            let error = prepared.expect_err(fault).to_string().replace('\\', "/");
            assert!(error.contains(path), "{fault}: {error}");
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
        }
        for fault in [
            // A path the project does not hold: an authored copy's, a
            // source's, a test file's.
            "javascript-source-path#javascript-frontend.write-authored",
            "javascript-source-path#javascript-frontend.instrument-source",
            "javascript-source-path#javascript-frontend.track-assertions.project-relative",
        ] {
            let (source_root, workspace, project) = frontend_fixture();
            let prepared = crate::fault::during(fault, || prepare_and_reload(&workspace, &project));
            assert!(prepared.is_err(), "{fault}");
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
        }
        // Supercov breaking its own invariant on a source or a test file stops
        // the preparation, naming the file.
        for site in ["instrument-source", "instrument-test"] {
            let (source_root, workspace, project) = frontend_fixture();
            let prepared = crate::fault::during(site, || {
                prepare_javascript_frontend(&workspace, &project, "collector", "cache")
            });
            assert!(
                matches!(prepared, Err(JavascriptFrontendError::Instrument { .. })),
                "{site}: {prepared:?}"
            );
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
        }
        let (source_root, workspace, project) = frontend_fixture();
        prepare_and_reload(&workspace, &project).unwrap();
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// The copy's `bunfig.toml` loads the Bun adapter before the preloads it
    /// names -- at the top and under `[test]`, one path or a list, in any
    /// directory -- and the project's follow in their order. The text as
    /// written is kept as the authored copy, and the rewritten one comes
    /// back from the cache. A config naming no preload, an empty list, a
    /// preload that is no path, or text that is no TOML is left as it is.
    #[test]
    fn a_bun_config_in_the_copy_loads_the_adapter_before_its_own_preloads() {
        let configs = [
            (
                "bunfig.toml",
                "preload = \"./first.ts\"\n[test]\ntimeout = 5000\npreload = [\"./a.ts\", \"./b.ts\"]\n",
            ),
            ("pkg/bunfig.toml", "[test]\npreload = \"./only.ts\"\n"),
            ("top/bunfig.toml", "preload = [\"./top.ts\"]\n"),
            ("none/bunfig.toml", "[test]\ntimeout = 5000\n"),
            ("empty/bunfig.toml", "[test]\npreload = []\n"),
            ("number/bunfig.toml", "preload = 1\n"),
            ("broken/bunfig.toml", "[test\npreload = \"./a.ts\"\n"),
        ];
        let fixture = || {
            let (source_root, workspace, project) = frontend_fixture();
            for (file, text) in configs {
                let path = workspace.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            (source_root, workspace, project)
        };
        let (source_root, workspace, project) = fixture();
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        fs::write(workspace.join("bunfig.toml"), configs[0].1).unwrap();
        let cache = read_javascript_frontend_cache(&workspace, "cache").unwrap();
        load_cached_javascript_frontend(&workspace, &cache, UNIX_EPOCH).unwrap();
        let adapter = workspace
            .join(".supercov/node_modules/bunTest.mjs")
            .to_string_lossy()
            .into_owned();
        let preloads = |file: &str, table: Option<&str>| {
            let text = fs::read_to_string(workspace.join(file)).unwrap();
            let document = text.parse::<toml_edit::DocumentMut>().unwrap();
            let item = table.map_or(document.as_item(), |table| &document[table]);
            item["preload"]
                .as_array()
                .unwrap()
                .iter()
                .map(|path| path.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(preloads("bunfig.toml", None), [&adapter, "./first.ts"]);
        assert_eq!(
            preloads("bunfig.toml", Some("test")),
            [&adapter, "./a.ts", "./b.ts"]
        );
        assert_eq!(
            preloads("pkg/bunfig.toml", Some("test")),
            [&adapter, "./only.ts"]
        );
        assert_eq!(preloads("top/bunfig.toml", None), [&adapter, "./top.ts"]);
        assert!(
            fs::read_to_string(workspace.join("bunfig.toml"))
                .unwrap()
                .contains("timeout = 5000")
        );
        let (rewritten, untouched) = configs.split_at(3);
        for (file, text) in rewritten {
            let authored = authored_path(&workspace, Path::new(file));
            assert_eq!(fs::read_to_string(authored).unwrap(), *text, "{file}");
        }
        for (file, text) in untouched {
            assert_eq!(fs::read_to_string(workspace.join(file)).unwrap(), *text);
            assert!(
                !authored_path(&workspace, Path::new(file)).exists(),
                "{file}"
            );
        }
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
        // Each step of it failing stops the preparation: the configurations
        // looked for, one read, its authored copy kept or the rewritten text
        // published.
        for fault in [
            "fs.read_dir#integrity.walk-files",
            "fs.read_to_string#javascript-frontend.configure-bun-preloads",
            "javascript-source-path#javascript-frontend.write-authored",
            // Package, script and types, two Playwright adapters, two
            // configurations and the bunfig's authored copy precede its
            // rewrite's.
            &format!("fs.rename@{}", RUNTIME_FILES.len() + 9),
        ] {
            let (source_root, workspace, project) = fixture();
            let prepared = crate::fault::during(fault, || prepare_and_reload(&workspace, &project));
            assert!(prepared.is_err(), "{fault}");
            if fault.starts_with("fs.rename") {
                let config = fs::read_to_string(workspace.join("bunfig.toml")).unwrap();
                assert_eq!(config, configs[0].1);
                assert!(authored_path(&workspace, Path::new("bunfig.toml")).exists());
            }
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
        }
    }

    #[test]
    fn a_source_that_cannot_be_published_keeps_its_authored_copy_and_stops_preparation() {
        let (source_root, workspace, project) = frontend_fixture();
        let path = workspace.join("src/example.mjs");
        let original = fs::read(&path).unwrap();
        // Package, script and types, two Playwright adapters, two
        // configurations, the authored copy and the copy's layout precede the
        // source's own atomic publication. The layout not written stops it
        // too.
        let layout = format!("fs.rename@{}", RUNTIME_FILES.len() + 9);
        let prepared = crate::fault::during(&layout, || {
            prepare_javascript_frontend(&workspace, &project, "collector", "cache")
        });
        assert!(
            matches!(&prepared, Err(JavascriptFrontendError::Io { path: failed, .. })
                if failed.ends_with(".supercov/node_modules/.layout/src/example.mjs.json")),
            "{prepared:?}"
        );
        let fault = format!("fs.rename@{}", RUNTIME_FILES.len() + 10);
        let prepared = crate::fault::during(&fault, || {
            prepare_javascript_frontend(&workspace, &project, "collector", "cache")
        });
        assert!(
            matches!(&prepared, Err(JavascriptFrontendError::Io { path: failed, .. }) if failed == &path),
            "{prepared:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            fs::read(authored_path(&workspace, Path::new("src/example.mjs"))).unwrap(),
            original
        );
        assert!(
            !workspace
                .join(".supercov/instrumentation-complete")
                .exists()
        );
        assert_eq!(fs::read_dir(workspace.join("src")).unwrap().count(), 1);
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        assert!(
            workspace
                .join(".supercov/instrumentation-complete")
                .exists()
        );
        assert_eq!(
            fs::read(authored_path(&workspace, Path::new("src/example.mjs"))).unwrap(),
            original
        );
        fs::remove_dir_all(source_root).unwrap();
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A source path the test fault says is not the project's is refused;
    /// without it, a plain relative path is taken.
    #[test]
    fn a_source_path_is_taken_only_inside_the_project() {
        use super::project_relative;
        assert!(
            crate::fault::during("javascript-source-path", || project_relative("src/a.js"))
                .is_err()
        );
        assert!(project_relative("src/a.js").is_ok());
        assert!(project_relative("../a.js").is_err());
    }

    /// A cached frontend is reused only when its schema, key and every
    /// artifact check out: a safe path, a cache file named by its digest, a
    /// well-formed digest, and contents that still have it. Restoring over a
    /// directory is refused.
    #[test]
    fn a_frontend_cache_is_reused_only_when_every_artifact_checks_out() {
        use super::*;
        let workspace = std::env::temp_dir().join(format!(
            "supercov-frontend-cache-{}-{}",
            std::process::id(),
            unique()
        ));
        fs::create_dir_all(workspace.join(FRONTEND_CACHE_DIRECTORY)).unwrap();
        let workspace = crate::test_directory::TestDirectory::adopt(workspace);
        let contents = b"export const a = 1;\n";
        let sha = format!("{:x}", Sha256::digest(contents));
        fs::write(
            workspace.join(FRONTEND_CACHE_DIRECTORY).join(&sha),
            contents,
        )
        .unwrap();
        let artifact = |path: &str, cache_file: String, sha256: String| serde_json::json!({ "path": path, "cacheFile": cache_file, "sha256": sha256 });
        let good = artifact(
            "src/a.js",
            format!("{FRONTEND_CACHE_DIRECTORY}/{sha}"),
            sha.clone(),
        );
        let write = |schema: u32, key: &str, artifacts: Vec<serde_json::Value>| {
            fs::write(
                workspace.join(FRONTEND_CACHE_FILE),
                serde_json::json!({
                    "schemaVersion": schema,
                    "key": key,
                    "images": false,
                    "assertionCalls": 0,
                    "artifacts": artifacts,
                })
                .to_string(),
            )
            .unwrap();
            read_javascript_frontend_cache(&workspace, "k").is_some()
        };
        assert!(write(
            FRONTEND_CACHE_SCHEMA_VERSION,
            "k",
            vec![good.clone()]
        ));
        assert!(!write(
            FRONTEND_CACHE_SCHEMA_VERSION + 1,
            "k",
            vec![good.clone()]
        ));
        assert!(!write(
            FRONTEND_CACHE_SCHEMA_VERSION,
            "other",
            vec![good.clone()]
        ));
        assert!(!write(FRONTEND_CACHE_SCHEMA_VERSION, "k", vec![]));
        let wrong = "0".repeat(64);
        for bad in [
            artifact(
                "../a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/{sha}"),
                sha.clone(),
            ),
            artifact("src/a.js", format!("../{sha}"), sha.clone()),
            artifact(
                "src/a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/other"),
                sha.clone(),
            ),
            artifact(
                "src/a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/abc"),
                "abc".into(),
            ),
            artifact(
                "src/a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/{}", sha.to_uppercase()),
                sha.to_uppercase(),
            ),
            artifact(
                "src/a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/{wrong}"),
                wrong.clone(),
            ),
        ] {
            assert!(
                !write(
                    FRONTEND_CACHE_SCHEMA_VERSION,
                    "k",
                    vec![good.clone(), bad.clone()]
                ),
                "{bad}"
            );
        }
        fs::write(
            workspace.join(FRONTEND_CACHE_DIRECTORY).join(&wrong),
            b"other",
        )
        .unwrap();
        assert!(!write(
            FRONTEND_CACHE_SCHEMA_VERSION,
            "k",
            vec![artifact(
                "src/a.js",
                format!("{FRONTEND_CACHE_DIRECTORY}/{wrong}"),
                wrong
            )]
        ));
        assert!(read_javascript_frontend_cache(&workspace.join("absent"), "k").is_none());
        fs::create_dir_all(workspace.join("src/dir")).unwrap();
        assert!(matches!(
            restore_cached_file(&workspace.join("src/dir"), contents, None),
            Err(JavascriptFrontendError::UnsafeSourcePath(_))
        ));
        restore_cached_file(&workspace.join("src/new.js"), contents, None).unwrap();
        restore_cached_file(&workspace.join("src/new.js"), b"again", None).unwrap();
        assert_eq!(fs::read(workspace.join("src/new.js")).unwrap(), b"again");
    }

    /// The layout of a copy the frontend wrote, kept apart from its map and
    /// checked against the copy: each of the author's runs is the source's
    /// text, each text in place of the author's lies in the copy and the
    /// source, each in order.
    fn checked_layout(workspace: &Path, file: &str) -> serde_json::Value {
        use base64::Engine as _;
        let code = fs::read_to_string(workspace.join(file)).unwrap();
        let layout: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(
                workspace
                    .join(LAYOUT_DIRECTORY)
                    .join(format!("{file}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        let encoded = code.rsplit("base64,").next().unwrap().trim_end();
        let map: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
        )
        .unwrap();
        let copy: Vec<u16> = code[..code.rfind("\n//# sourceMappingURL").unwrap()]
            .encode_utf16()
            .collect();
        assert!(
            map.as_object()
                .unwrap()
                .keys()
                .all(|field| !field.starts_with("x_supercov")),
            "{map}"
        );
        let source: Vec<u16> = map["sourcesContent"][0]
            .as_str()
            .unwrap()
            .encode_utf16()
            .collect();
        let numbers = |field: &str| -> Vec<usize> {
            layout[field]
                .as_array()
                .unwrap_or_else(|| panic!("{field} in {layout}"))
                .iter()
                .map(|value| value.as_u64().unwrap() as usize)
                .collect()
        };
        let mut covered = 0;
        for run in numbers("x_supercovAuthored").chunks(3) {
            let [at, length, from] = [run[0], run[1], run[2]];
            assert_eq!(
                copy[at..at + length],
                source[from..from + length],
                "{run:?}"
            );
            covered += length;
        }
        for run in numbers("x_supercovReplaced").chunks(4) {
            let [at, length, from, replaced] = [run[0], run[1], run[2], run[3]];
            assert!(at + length <= copy.len() && from + replaced <= source.len());
            covered += replaced;
        }
        assert!(covered <= source.len());
        layout
    }

    /// Each copy's map says where the author's text runs in it, where its
    /// own text stands in place of the author's, and, for a loop wrapped in
    /// a `try`, where V8's range after the loop ends without Supercov: once
    /// the frontend's own edits (the loader, a banner, a longer runtime
    /// path) are made too.
    #[test]
    fn a_copys_map_says_where_the_authors_text_is() {
        let (source_root, workspace, _) = frontend_fixture();
        let loops = "export function chain(value) {\n  return value?.call?.();\n}\n\
export function inIf(xs) {\n  if (xs) {\n    for (const x of xs) { return x; }\n  }\n  return 0;\n}\n\
export function inBody(xs) {\n  for (const x of xs) { return x; }\n}\n\
export function inBare(xs) {\n  { for (const x in xs) { return x; } }\n}\n\
export function inCase(xs) {\n  switch (xs.length) { case 1: for (const x of xs) { return x; } }\n}\n\
export function unbraced(xs) {\n  if (xs) for (const x of xs) { return x; }\n}\n\
export function labelled(xs) {\n  outer: for (const x of xs) { break outer; }\n  l: { for (const x of xs) { break l; } }\n}\n\
export class K { static { for (const x of [1]) { break; } } }\n\
for (const x of [1]) { break; }\n";
        let typed = "export function only(xs: number[]): number {\n  for (const x of xs) { return x; }\n  return 0;\n}\n";
        for root in [&source_root, &workspace] {
            fs::write(root.join("src/loops.mjs"), loops).unwrap();
            fs::write(root.join("src/typed.ts"), typed).unwrap();
        }
        let project = discover_coverage_project(
            &source_root,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let ends_after = |source: &str, text: &str, nth: usize| {
            source.match_indices(text).nth(nth).unwrap().0 + text.len()
        };
        let map = checked_layout(&workspace, "src/loops.mjs");
        let replaced = map["x_supercovReplaced"].as_array().unwrap();
        let places = replaced
            .chunks(4)
            .map(|run| {
                let (from, length) = (
                    run[2].as_u64().unwrap() as usize,
                    run[3].as_u64().unwrap() as usize,
                );
                &loops[from..from + length]
            })
            .collect::<Vec<_>>();
        assert!(
            places.windows(2).any(|pair| pair == ["?.call", "?.("]),
            "{places:?}"
        );
        // Past the `}` of the braced body around the loop, before a
        // function's; nothing in a case, a labelled block, a static block,
        // the program's top, or for a loop that is a body itself.
        let body_end = |nth| ends_after(loops, "\n}", nth) - 1;
        let expected = [
            (
                ends_after(loops, "return x; }", 0),
                ends_after(loops, "\n  }", 0),
            ),
            (ends_after(loops, "return x; }", 1), body_end(2)),
            (ends_after(loops, "return x; }", 2), body_end(3)),
            (ends_after(loops, "break outer; }", 0), body_end(6)),
        ]
        .into_iter()
        .flat_map(|(end, after)| [end as u64, after as u64])
        .collect::<Vec<_>>();
        assert_eq!(map["x_supercovContinued"], serde_json::json!(expected));
        // A TypeScript copy: a banner above the author's text, its runtime's
        // path written in.
        let typed_code = fs::read_to_string(workspace.join("src/typed.ts")).unwrap();
        assert!(
            typed_code.starts_with(GENERATED_SOURCE_BANNER),
            "{typed_code}"
        );
        let map = checked_layout(&workspace, "src/typed.ts");
        assert_eq!(
            map["x_supercovContinued"],
            serde_json::json!([
                ends_after(typed, "return x; }", 0),
                ends_after(typed, "\n  return 0;\n", 0)
            ])
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// A source that asserts is one copy with one map, the author's file's,
    /// and one loader: its assertions were a second pass over the written
    /// copy, whose map of the instrumented text won. One whose edits cannot
    /// be laid in runs as written.
    #[test]
    fn a_source_that_asserts_keeps_its_one_map() {
        let source = "import assert from 'node:assert';\nexport function check(value) {\n  assert(value > 2);\n  return value;\n}\n";
        let fixture = || {
            let (source_root, workspace, _) = frontend_fixture();
            for root in [&source_root, &workspace] {
                fs::write(root.join("src/check.mjs"), source).unwrap();
            }
            let project = discover_coverage_project(
                &source_root,
                &BTreeMap::new(),
                &["node".into(), "--test".into()],
            )
            .unwrap();
            (source_root, workspace, project)
        };
        let (source_root, workspace, project) = fixture();
        let prepared =
            prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        // The test's own assertion, and the source's.
        assert_eq!(prepared.assertion_calls, 2);
        let code = fs::read_to_string(workspace.join("src/check.mjs")).unwrap();
        for once in [
            "sourceMappingURL",
            crate::js_instrumenter::RUNTIME_LOADER_START,
            "(\"node:assert.ok\", \"src/check.mjs:3:3\", ",
        ] {
            assert_eq!(code.matches(once).count(), 1, "{once} in {code}");
        }
        let layout = checked_layout(&workspace, "src/check.mjs");
        assert_eq!(layout["x_supercovReplaced"], serde_json::json!([]));
        assert_eq!(
            fs::read_to_string(workspace.join(AUTHORED_DIRECTORY).join("src/check.mjs")).unwrap(),
            source
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);

        let (source_root, workspace, project) = fixture();
        let prepared = crate::fault::during("text-edits", || {
            prepare_javascript_frontend(&workspace, &project, "collector", "cache")
        })
        .unwrap();
        assert!(
            prepared
                .manifest
                .limitations
                .iter()
                .any(|limitation| limitation.id == "javascript-file-not-parsed#src/check.mjs"),
            "{:?}",
            prepared.manifest.limitations
        );
        assert_eq!(
            fs::read_to_string(workspace.join("src/check.mjs")).unwrap(),
            source
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// An edit of the copy after its layout moves the layout's entries after
    /// it and keeps those before; one inside the copy's text an entry places
    /// drops the layout.
    #[test]
    fn an_edit_of_the_copy_moves_its_layout_or_drops_it() {
        let code = "ab__cdé";
        let layout = || {
            Some(serde_json::json!({
                "mappings": "",
                "x_supercovAuthored": [0, 2, 0, 5, 1, 2],
                "x_supercovReplaced": [2, 2, 2, 0],
                "x_supercovContinued": [1, 2],
            }))
        };
        let mut moved = layout();
        move_authored(&mut moved, code, 4, 0, "xyz");
        let moved = moved.unwrap();
        assert_eq!(
            moved["x_supercovAuthored"],
            serde_json::json!([0, 2, 0, 8, 1, 2])
        );
        assert_eq!(moved["x_supercovReplaced"], serde_json::json!([2, 2, 2, 0]));
        assert_eq!(moved["x_supercovContinued"], serde_json::json!([1, 2]));
        let mut dropped = layout();
        move_authored(&mut dropped, code, 3, 1, "");
        let dropped = dropped.unwrap();
        assert!(
            dropped.get("x_supercovAuthored").is_none()
                && dropped.get("x_supercovReplaced").is_none()
        );
        let mut none = None;
        move_authored(&mut none, code, 0, 0, "x");
        assert!(none.is_none());
        let mut bare = Some(serde_json::json!({ "mappings": "" }));
        move_authored(&mut bare, code, 0, 0, "x");
        assert_eq!(bare, Some(serde_json::json!({ "mappings": "" })));
    }

    // Sprockets reads directives only from the comments a file opens with.
    #[test]
    fn sprockets_directives_stay_where_sprockets_reads_them() {
        let source = "// The manifest.\n//= link_tree ../images\n//= link_tree ../builds\n";
        let mut output: crate::js_instrumenter::CandidateOutput = serde_json::from_value(serde_json::json!({
            "engine": "", "complete": true, "supportedSurface": "",
            "code": "(() => { runtime(); })();\nconst __b = 1;\n// The manifest.\n//= link_tree ../images\n//= link_tree ../builds\n",
            "map": { "version": 3, "mappings": "AAAA;AACA;;;;", "x_supercovAuthored": [0, 1, 0], "x_supercovReplaced": [] },
            "decisions": [], "points": [], "branches": [], "coverageLimitations": [], "limitations": []
        }))
        .unwrap();
        keep_directives_first(source, &mut output);
        // The author's lines moved: the map no longer says where they are.
        let map = output.map.as_ref().unwrap();
        assert!(map.get("x_supercovAuthored").is_none() && map.get("x_supercovReplaced").is_none());
        assert!(
            output
                .code
                .starts_with("//= link_tree ../images\n//= link_tree ../builds\n(() =>"),
            "{}",
            output.code
        );
        // The code's own lines keep their segments, behind the moved lines.
        assert_eq!(output.map.as_ref().unwrap()["mappings"], ";;AAAA;AACA;;");
        // A file that opens with code is left alone.
        let mut untouched = output.clone();
        untouched.code = "x();\n//= not a directive\n".into();
        let before = untouched.code.clone();
        keep_directives_first("x();\n//= not a directive\n", &mut untouched);
        assert_eq!(untouched.code, before);
    }

    /// The helpers' type specifier written longer moves the map with it: the
    /// author's first code shares their line and still maps to its own place.
    #[test]
    fn a_longer_helper_type_specifier_moves_the_authors_columns_with_it() {
        let source = "export const a = 1;\n";
        let mut output =
            crate::js_instrumenter::instrument_direct_candidate(source, "src/a.ts").unwrap();
        let from = crate::js_instrumenter::RUNTIME_TYPES_MODULE;
        assert!(output.code.matches(from).count() >= 1, "{}", output.code);
        replace_keeping_map(&mut output, from, "../.supercov/node_modules/runtime.mjs");
        assert!(!output.code.contains(from));
        let map =
            oxc_sourcemap::SourceMap::from_json_string(&output.map.as_ref().unwrap().to_string())
                .unwrap();
        let (line, text) = output
            .code
            .split('\n')
            .enumerate()
            .find(|(_, text)| text.contains("export const a"))
            .unwrap();
        let column = text[..text.find("export const a").unwrap()]
            .encode_utf16()
            .count() as u32;
        assert!(
            map.get_tokens()
                .any(|token| token.get_dst_line() == line as u32
                    && token.get_dst_col() == column
                    && token.get_src_line() == 0
                    && token.get_src_col() == 0),
            "{}",
            output.code
        );
    }

    /// Module syntax at a line's start, spaced or not, makes a module; an
    /// `import(...)` call or `import.meta` does not.
    #[test]
    fn a_module_is_told_by_its_declarations_however_spaced() {
        let path = Path::new("src/a.js");
        for module in [
            "import x from 'y';\n",
            "import{h as h1}from\"r\";const a = 1;\n",
            "  export const a = 1;\n",
            "export{a};\n",
            "import\"./side.js\";\n",
            "export*from\"./b.js\";\n",
            "var h_1=globalThis.__supercovRuntime.mcdcBegin;import{one}from\"./one.mjs\"\n",
        ] {
            assert!(is_es_module(path, module), "{module}");
        }
        for script in [
            "import('./lazy.js');\n",
            "const url = import.meta.url;\n",
            "importer();\nexported = 1;\n",
            "import_x();\nexport$ = 1;\nimport.meta.hot?.accept();\n",
        ] {
            assert!(!is_es_module(path, script), "{script}");
        }
        assert!(is_es_module(Path::new("a.mjs"), ""));
        assert!(!is_es_module(Path::new("a.cjs"), "export const a = 1;"));
    }

    // A TypeScript file's helpers are declared with their types.
    #[test]
    fn a_helper_declaration_is_found_with_or_without_its_type() {
        let global = "globalThis.__SUPERCOV_DIRECT_RUNTIME__";
        let untyped =
            "var x = 1;\nvar h_1 = globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin, c_1 = 2;";
        assert_eq!(helper_declaration(untyped, "h_1", global, false), Some(15));
        // As the copy of the author's text inserts it: on one line, unspaced.
        let inserted =
            "var h_1=globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin,c_1=2;const a = 1;";
        assert_eq!(helper_declaration(inserted, "h_1", global, false), Some(4));
        let typed_inserted = "var h_1:typeof import(\"./r.mjs\").mcdcBegin=globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin;";
        assert_eq!(
            helper_declaration(typed_inserted, "h_1", global, true),
            Some(4)
        );
        let typed = "var h_1: typeof import(\"./r.mjs\").mcdcBegin = globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin, c_1 = 2;";
        assert_eq!(helper_declaration(typed, "h_1", global, true), Some(4));
        assert_eq!(helper_declaration(typed, "h_1", global, false), None);
        // A use of the name elsewhere is not its declaration.
        assert_eq!(
            helper_declaration(
                "h_1(); var h_1 = globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin;",
                "h_1",
                global,
                true
            ),
            Some(11)
        );
        // A name the code never mentions is declared nowhere.
        assert_eq!(helper_declaration("var x = 1;", "h_1", global, false), None);
    }

    // Each directly served file carries a copy, so it carries no comments.
    #[test]
    fn the_copy_of_the_runtime_a_file_carries_is_compact() {
        let source = include_str!("../runtime-assets/javascript/runtime.mjs");
        let compact = compact_runtime(source);
        assert!(
            compact.len() * 3 < source.len() * 2,
            "{} of {}",
            compact.len(),
            source.len()
        );
        let export_start = compact.rfind("\nexport {").unwrap();
        assert_eq!(
            &compact[export_start..],
            &source[source.rfind("\nexport {").unwrap()..]
        );
        let allocator = oxc_allocator::Allocator::default();
        let parsed = oxc_parser::Parser::new(
            &allocator,
            &compact[..export_start],
            oxc_span::SourceType::cjs(),
        )
        .parse();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    }
    /// An instrumentation map is inlined only where there is one, as an
    /// object, with its mappings written as text.
    #[test]
    fn only_a_whole_map_is_inlined() {
        let file = Path::new("src/a.js");
        for map in [
            None,
            Some(serde_json::json!([])),
            Some(serde_json::json!({})),
            Some(serde_json::json!({ "mappings": 1 })),
        ] {
            assert!(
                inline_instrumentation_map("a;\n", map.as_ref(), file, "a;\n").is_none(),
                "{map:?}"
            );
        }
        let map = serde_json::json!({ "version": 3, "mappings": "AAAA" });
        assert!(inline_instrumentation_map("a;\n", Some(&map), file, "a;\n").is_some());
    }

    #[test]
    fn ancestor_description_names_each_component_and_its_state() {
        let root = std::env::temp_dir().join(format!("supercov-ancestors-{}", unique()));
        fs::create_dir_all(root.join("present")).unwrap();
        fs::write(root.join("present/file.txt"), b"x").unwrap();
        let described = super::describe_ancestors(&root.join("present/file.txt/child"));
        assert!(described.contains("present=dir"), "{described}");
        assert!(described.contains("file.txt=file"), "{described}");
        assert!(described.ends_with("child=missing"), "{described}");
        assert_eq!(super::describe_ancestors(Path::new("")), "");
        fs::remove_dir_all(&root).unwrap();
    }

    use super::*;

    /// A project builds images when a Dockerfile or compose file sits at its
    /// root or one directory down, in any of the names Docker reads; one
    /// deeper, in a hidden directory or in `node_modules` does not count.
    #[test]
    fn a_project_builds_images_when_a_docker_file_is_near_its_root() {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let case = |files: &[&str]| {
            let root = std::env::temp_dir().join(format!(
                "supercov-images-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            for file in files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "FROM node\n").unwrap();
            }
            let images = builds_images(&root);
            fs::remove_dir_all(&root).unwrap();
            images
        };
        for files in [
            &["Dockerfile"][..],
            &["Dockerfile.dev"],
            &["api/app.dockerfile"],
            &["compose.yaml"],
            &["deploy/docker-compose.yml"],
        ] {
            assert!(case(files), "{files:?}");
        }
        for files in [
            &["src/index.js"][..],
            &["a/b/Dockerfile"],
            &[".devcontainer/Dockerfile"],
            &["node_modules/Dockerfile"],
        ] {
            assert!(!case(files), "{files:?}");
        }
    }
    use crate::project_discovery::discover_coverage_project;

    /// A file written where its directory is missing gets the directory
    /// first; a directory, or a file, that still cannot be made is the
    /// write's failure, and leaves nothing behind.
    #[test]
    fn a_write_whose_directory_is_missing_makes_it_or_fails() {
        let root = temporary("atomic-directory");
        let path = root.join("made/later/file.txt");
        crate::fault::during("fs.open_with:2@1", || atomic_write(&path, b"x")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"x");
        let other = root.join("missing/file.txt");
        for faults in ["fs.open_with:2@1,fs.create_dir_all", "fs.open_with:2"] {
            assert!(
                crate::fault::during(faults, || atomic_write(&other, b"y")).is_err(),
                "{faults}"
            );
            assert!(!other.exists(), "{faults}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    fn temporary(name: &str) -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/supercov-test-fixtures")
            .join(format!("javascript-frontend-{name}-{}", unique()));
        // These tests validate frontend contents and manifest construction.
        // The dedicated workspace/platform suite owns directory-creation,
        // link, rename, ENOSPC, crash, and cleanup behavior on every OS. Keep
        // semantic fixtures in Cargo's ignored target tree so hosted-runner
        // policies on the system temporary directory cannot affect them.
        fs::create_dir_all(&path).unwrap();
        crate::workspace::canonicalize_simplified(path).unwrap()
    }

    #[test]
    fn browser_mode_gets_a_browser_setup_and_the_command_that_carries_its_evidence() {
        let generated = temporary("browser-mode-config");
        write_vitest_commands(&generated).unwrap();
        let adapter = fs::read_to_string(generated.join("vitestCommands.mjs")).unwrap();
        // Evidence leaves the browser over Vitest's own command channel. The
        // dev-server endpoint this replaced was reachable by anything loaded in
        // that realm and took the test file's identity on the browser's word.
        assert!(adapter.contains("export function supercovBrowserCommands(root)"));
        assert!(adapter.contains("__supercovEvidence(context, payload, suffix)"));
        assert!(adapter.contains("const absolute = context.testPath;"));
        assert!(!adapter.contains("configureServer"), "{adapter}");
        assert!(!adapter.contains("__supercov/evidence"), "{adapter}");
        // A suffix names one directory beneath the evidence directory; a
        // traversing one has to be refused rather than resolved.
        assert!(adapter.contains("supercovEvidenceSuffix = /^[A-Za-z0-9._-]+$/"));
        assert!(adapter.contains("Supercov refused an unusable evidence suffix"));
    }

    #[test]
    fn a_browser_mode_project_loads_the_setup_that_can_run_in_a_browser() {
        // The node setup reaches node:fs through atomic.cjs; Vite externalises
        // that for the client, and the suite fails before collecting a test.
        let workspace = temporary("browser-mode-setup");
        let generated = workspace.join(".supercov");
        fs::create_dir_all(&generated).unwrap();
        fs::write(workspace.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(
            workspace.join("src/example.mjs"),
            "export const one = () => 1;\n",
        )
        .unwrap();
        let project = discover_coverage_project(
            &workspace,
            &BTreeMap::new(),
            &["npx".into(), "vitest".into(), "run".into()],
        )
        .unwrap();
        let path = write_vitest_config(&workspace, &project, &generated).unwrap();
        let config = fs::read_to_string(path).unwrap();
        assert!(config.contains("config?.test?.browser?.enabled"));
        assert!(config.contains("'.supercov/node_modules/vitestBrowser.mjs'"));
        assert!(config.contains("`.supercov/node_modules/${supercovNodeSetup}`"));
        // The command exists only for the mode that uses it.
        assert!(config.contains("browser: { commands: supercovBrowserCommands(process.cwd()) }"));
        assert!(config.contains("...supercovBrowserTest(loaded?.config)"));
    }

    /// A project whose `tests/e2e/playwright.config.ts` exists beside a
    /// command that is not Playwright. The workspace is a copy of the source
    /// project, prepared the way a run prepares it.
    fn frontend_beside_a_browser_config(
        command: &[&str],
        source_name: &str,
        source: &str,
        environment: &BTreeMap<String, String>,
    ) -> (PathBuf, PathBuf, CoverageProject) {
        let source_root = temporary("browser-config-source");
        let workspace = temporary("browser-config-workspace");
        for root in [&source_root, &workspace] {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("tests/e2e")).unwrap();
            fs::write(root.join("src").join(source_name), source).unwrap();
            // Shapes the loader has to serve besides the file a test names:
            // an ES module and a CommonJS script.
            fs::write(
                root.join("src/companion.mjs"),
                "export const chosen = (a) => a ? 1 : 0;\n",
            )
            .unwrap();
            fs::write(
                root.join("src/companion.cjs"),
                "module.exports = function chosen(a) { return a ? 1 : 0; };\n",
            )
            .unwrap();
            fs::write(
                root.join("tests/e2e/playwright.config.ts"),
                "export default {};\n",
            )
            .unwrap();
            fs::write(root.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        }
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        let words = command
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>();
        let project = discover_coverage_project(&source_root, environment, &words).unwrap();
        (source_root, workspace, project)
    }

    /// A source that may be run without the preload has to install the
    /// runtime before its first probe: either the small loader that reads the
    /// workspace's bootstrap, or an embedded copy of the runtime.
    fn self_bootstraps(code: &str) -> bool {
        code.contains(crate::js_instrumenter::RUNTIME_LOADER_START)
            || code.contains("(() => { if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {")
    }

    /// A config in the project is not a command that runs in a browser. A
    /// unit-test command in a project that also has a Playwright config runs
    /// where no page does, so its sources need the loader that saves a
    /// process the preload never reached -- the shape of a Bun suite, or a
    /// guest process. Skipping it made every source throw at its first probe.
    #[test]
    fn a_browser_config_does_not_suppress_the_loader_for_a_unit_test_command() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        for command in [
            vec!["node", "--test"],
            vec!["npx", "vitest", "run"],
            vec!["npx", "jest"],
            vec!["bun", "test"],
        ] {
            let (_, workspace, project) =
                frontend_beside_a_browser_config(&command, "example.ts", source, &BTreeMap::new());
            assert!(
                project.playwright_config.is_some(),
                "the fixture's Playwright config was not discovered for {command:?}"
            );
            prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
            let transformed = fs::read_to_string(workspace.join("src/example.ts")).unwrap();
            assert!(
                transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START),
                "{command:?} runs no browser, but its source cannot install the runtime itself; first line: {}",
                transformed
                    .lines()
                    .nth(2)
                    .unwrap_or_default()
                    .chars()
                    .take(120)
                    .collect::<String>()
            );
        }
    }

    /// The loader is per language style, not per TypeScript: a JavaScript
    /// source read from a global needs it for the same reason.
    #[test]
    fn a_browser_config_does_not_suppress_the_loader_for_javascript_sources() {
        let source = "export function value(a, b) {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let (_, workspace, project) = frontend_beside_a_browser_config(
            &["node", "--test"],
            "example.mjs",
            source,
            &BTreeMap::new(),
        );
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        assert!(
            transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START),
            "a JavaScript source beside a Playwright config lost its loader"
        );
    }

    /// The rule is per source file, whatever its language style. Every
    /// instrumented file that reads the runtime off a global, in a project
    /// with a browser config but a unit-test command, has to be able to
    /// install it itself.
    #[test]
    fn every_source_beside_a_browser_config_can_install_the_runtime() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let (_, workspace, project) = frontend_beside_a_browser_config(
            &["node", "--test"],
            "example.ts",
            source,
            &BTreeMap::new(),
        );
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        for file in &project.source_files {
            let transformed = fs::read_to_string(workspace.join(file)).unwrap();
            if !transformed.contains("globalThis.__SUPERCOV_DIRECT_RUNTIME__") {
                continue;
            }
            assert!(
                self_bootstraps(&transformed),
                "{} reads the runtime off a global but cannot install it",
                file
            );
        }
    }

    /// A package-manager command reaches the unit runner through a script;
    /// the mode still belongs to the command, not the config file.
    #[test]
    fn a_browser_config_does_not_suppress_the_loader_behind_a_package_script() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let source_root = temporary("script-browser-config-source");
        let workspace = temporary("script-browser-config-workspace");
        for root in [&source_root, &workspace] {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("tests/e2e")).unwrap();
            fs::write(root.join("src/example.ts"), source).unwrap();
            fs::write(
                root.join("tests/e2e/playwright.config.ts"),
                "export default {};\n",
            )
            .unwrap();
            fs::write(
                root.join("package.json"),
                "{\"type\":\"module\",\"scripts\":{\"test\":\"node --test\"}}\n",
            )
            .unwrap();
        }
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        let project = discover_coverage_project(
            &source_root,
            &BTreeMap::new(),
            &["npm".into(), "test".into()],
        )
        .unwrap();
        assert!(project.playwright_config.is_some());
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.ts")).unwrap();
        assert!(
            transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START),
            "`npm test` runs node --test, but the Playwright config suppressed the loader"
        );
    }

    /// The same rule for a config a caller names through the environment
    /// rather than one the discovery finds in `tests/`.
    #[test]
    fn a_configured_browser_config_does_not_suppress_the_loader_for_a_unit_test_command() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let mut environment = BTreeMap::new();
        environment.insert(
            "SUPERCOV_PLAYWRIGHT_CONFIG".into(),
            "tests/e2e/playwright.config.ts".into(),
        );
        let (_, workspace, project) = frontend_beside_a_browser_config(
            &["node", "--test"],
            "example.ts",
            source,
            &environment,
        );
        assert!(project.playwright_config.is_some());
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.ts")).unwrap();
        assert!(
            transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START),
            "a configured Playwright config beside a unit-test command left the source without a loader"
        );
    }

    /// A real browser command must still give every source a runtime: the
    /// inline copy a page loads, because `bootstrap.cjs` is not there to run.
    /// TypeScript declarations are typed whatever the project's images are,
    /// and asking for the untyped form skipped the copy for every `.ts`
    /// file in a browser project with no Dockerfile.
    #[test]
    fn a_browser_command_gives_typescript_sources_a_runtime() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        for name in ["example.ts", "example.tsx", "example.mts", "example.cts"] {
            let (_, workspace, project) = frontend_beside_a_browser_config(
                &["npx", "playwright", "test"],
                name,
                source,
                &BTreeMap::new(),
            );
            prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
            let transformed = fs::read_to_string(workspace.join("src").join(name)).unwrap();
            assert!(
                transformed.contains("(() => { if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {"),
                "{name}: a TypeScript browser source needs its inline fallback; first line: {}",
                transformed
                    .lines()
                    .nth(2)
                    .unwrap_or_default()
                    .chars()
                    .take(120)
                    .collect::<String>()
            );
        }
    }

    /// A browser suite that builds images already asks for the typed helper
    /// declaration, so its TypeScript sources get the embedded runtime; that
    /// path must keep working.
    #[test]
    fn a_browser_command_with_images_gives_typescript_sources_a_runtime() {
        let source = "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let (_, workspace, project) = frontend_beside_a_browser_config(
            &["npx", "playwright", "test"],
            "example.ts",
            source,
            &BTreeMap::new(),
        );
        fs::write(workspace.join("Dockerfile"), "FROM scratch\n").unwrap();
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.ts")).unwrap();
        assert!(
            transformed.contains("(() => { if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {"),
            "a TypeScript source in an image-building browser suite cannot install the runtime"
        );
    }

    /// The other half of the rule: a JavaScript source in a real browser
    /// suite carries the embedded runtime and guards its host loader from
    /// executing `Function` in a page.
    #[test]
    fn a_browser_command_gives_javascript_sources_a_guarded_loader_and_inline_runtime() {
        let source = "export function value(a, b) {\n  if (a || b) return 1;\n  return 0;\n}\n";
        let (_, workspace, project) = frontend_beside_a_browser_config(
            &["npx", "playwright", "test"],
            "example.mjs",
            source,
            &BTreeMap::new(),
        );
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        assert!(
            transformed.contains("(() => { if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {"),
            "a browser suite's JavaScript source lost its embedded runtime"
        );
        assert!(
            transformed.contains("if (globalThis.process?.versions?.node)"),
            "the host loader must be guarded in browser contexts"
        );
    }

    /// A unit-test project with no browser config keeps the loader: the
    /// guard for the tests above must not simply remove the condition.
    #[test]
    fn a_unit_test_project_keeps_the_loader_without_a_browser_config() {
        let workspace = temporary("no-browser-config");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        fs::write(
            workspace.join("src/example.ts"),
            "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n",
        )
        .unwrap();
        fs::write(workspace.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        let project = discover_coverage_project(
            &workspace,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        assert!(project.playwright_config.is_none());
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let transformed = fs::read_to_string(workspace.join("src/example.ts")).unwrap();
        assert!(transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START));
    }

    #[test]
    fn runtime_isolation_replaces_only_the_assignment_marker() {
        let source = concat!(
            "const runtimeInstanceToken = \"__SUPERCOV_RUNTIME_INSTANCE__\";\n",
            "const selected = runtimeInstanceToken === \"__SUPERCOV_\" + \"RUNTIME_INSTANCE__\";\n"
        );
        let isolated = isolate_runtime(source, "collector-123").unwrap();
        assert!(isolated.contains("runtimeInstanceToken = \"collector-123\""));
        assert!(isolated.contains("=== \"__SUPERCOV_\" + \"RUNTIME_INSTANCE__\""));
    }

    #[test]
    fn copied_runtime_does_not_reference_unshipped_source_maps() {
        let generated = temporary("runtime-source-maps");
        copy_runtime(&generated, "collector-test").unwrap();
        for name in ["vitest.mjs", "provenance.cjs", "atomic.cjs"] {
            let contents = fs::read_to_string(generated.join(name)).unwrap();
            assert!(
                !contents.contains("sourceMappingURL"),
                "runtime shim retained a source-map directive: {name}"
            );
        }
        fs::remove_dir_all(generated).unwrap();
    }

    #[test]
    fn prepares_sorted_complete_manifest_without_touching_source_project() {
        let source_root = temporary("source");
        let workspace = temporary("workspace");
        fs::create_dir_all(source_root.join("src")).unwrap();
        fs::write(
            source_root.join("src/example.mjs"),
            "export function value(a, b) { if (a || b) return 1; return 0; }\n",
        )
        .unwrap();
        fs::write(source_root.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        fs::copy(
            source_root.join("src/example.mjs"),
            workspace.join("src/example.mjs"),
        )
        .unwrap();
        let project = discover_coverage_project(
            &source_root,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        let original = fs::read_to_string(source_root.join("src/example.mjs")).unwrap();
        let prepared =
            prepare_javascript_frontend(&workspace, &project, "collector-test", "cache-test")
                .unwrap();
        assert_eq!(
            fs::read_to_string(source_root.join("src/example.mjs")).unwrap(),
            original
        );
        let transformed = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        assert!(transformed.contains("__SUPERCOV_DIRECT_RUNTIME__"));
        assert_eq!(prepared.manifest.decisions.len(), 1);
        assert!(!prepared.manifest.points.is_empty());
        assert_eq!(prepared.manifest.scope, project.source_scope);
        assert!(prepared.manifest_path.is_file());
        assert!(prepared.preload_path.is_file());
        assert!(prepared.playwright_config_path.is_file());
        assert!(prepared.vitest_config_path.is_file());
        assert_eq!(prepared.assertion_calls, 0);
        let cache = read_javascript_frontend_cache(&workspace, "cache-test").unwrap();
        assert_eq!(
            javascript_frontend_reuse_paths(&cache),
            [
                PathBuf::from(".supercov/frontend-cache.json"),
                PathBuf::from(".supercov/frontend-cache-artifacts"),
            ]
        );
        assert!(
            cache
                .artifacts
                .iter()
                .all(|artifact| !artifact.cache_file.contains("src/")
                    && !artifact.cache_file.contains("tests/"))
        );
        fs::write(workspace.join("src/example.mjs"), &original).unwrap();
        fs::remove_file(&prepared.manifest_path).unwrap();
        let restored = load_cached_javascript_frontend(&workspace, &cache, UNIX_EPOCH).unwrap();
        assert_eq!(restored.manifest, prepared.manifest);
        assert_eq!(
            fs::read_to_string(workspace.join("src/example.mjs")).unwrap(),
            transformed
        );
        // It has the time it was first written, unless a copied file is as
        // new: a build then has to find it newer than its output.
        let modified = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        let first = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for artifact in &cache.artifacts {
            fs::File::options()
                .write(true)
                .open(workspace.join(&artifact.cache_file))
                .unwrap()
                .set_modified(first)
                .unwrap();
        }
        fs::write(workspace.join("src/example.mjs"), &original).unwrap();
        load_cached_javascript_frontend(&workspace, &cache, UNIX_EPOCH).unwrap();
        assert_eq!(modified(&workspace.join("src/example.mjs")), first);
        // One already there, as a file nothing was changed in is, is left.
        load_cached_javascript_frontend(&workspace, &cache, first).unwrap();
        assert_eq!(modified(&workspace.join("src/example.mjs")), first);
        fs::write(workspace.join("src/example.mjs"), &original).unwrap();
        load_cached_javascript_frontend(&workspace, &cache, first).unwrap();
        assert!(modified(&workspace.join("src/example.mjs")) > first);
        // A cache of nothing restores nothing, and a manifest that is no
        // JSON is no frontend to load.
        let mut nothing = cache.clone();
        nothing.artifacts.clear();
        assert!(load_cached_javascript_frontend(&workspace, &nothing, UNIX_EPOCH).is_ok());
        fs::write(&prepared.manifest_path, "{").unwrap();
        assert!(matches!(
            load_cached_javascript_frontend(&workspace, &nothing, UNIX_EPOCH),
            Err(JavascriptFrontendError::Serialize(_))
        ));
        fs::write(workspace.join(&cache.artifacts[0].cache_file), "corrupt").unwrap();
        assert!(read_javascript_frontend_cache(&workspace, "cache-test").is_none());
        fs::write(workspace.join(FRONTEND_CACHE_FILE), "{").unwrap();
        assert!(read_javascript_frontend_cache(&workspace, "cache-test").is_none());
        // A project whose scope lists nothing -- servers measured, no
        // JavaScript of its own -- prepares with nothing to arm.
        let bare = CoverageProject {
            source_files: Vec::new(),
            source_scope: crate::source_discovery::SourceScope {
                entries: Vec::new(),
                ..project.source_scope.clone()
            },
            ..project.clone()
        };
        let empty =
            prepare_javascript_frontend(&workspace, &bare, "collector-bare", "cache-bare").unwrap();
        assert!(empty.manifest.points.is_empty());
        fs::remove_dir_all(source_root).unwrap();
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A file name longer than any filesystem takes.
    fn too_long() -> String {
        "n".repeat(300)
    }

    #[cfg(unix)]
    #[test]
    fn a_restored_file_replaces_a_link_and_never_writes_through_it() {
        let root = temporary("restore-link");
        fs::write(root.join("target.txt"), "the project's own\n").unwrap();
        std::os::unix::fs::symlink(root.join("target.txt"), root.join("a.js")).unwrap();
        restore_cached_file(&root.join("a.js"), b"cached\n", None).unwrap();
        assert!(fs::symlink_metadata(root.join("a.js")).unwrap().is_file());
        assert_eq!(fs::read_to_string(root.join("a.js")).unwrap(), "cached\n");
        assert_eq!(
            fs::read_to_string(root.join("target.txt")).unwrap(),
            "the project's own\n"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// A strong pass keeps the authored copy of a source it gives no switch,
    /// which runs as written, but for the assertions it makes: those are
    /// tracked as a test file's are. A copy that cannot be kept stops the
    /// preparation.
    #[test]
    fn a_strong_pass_keeps_a_source_it_gives_no_switch_as_written() {
        use crate::js_instrumenter::{STRONG_FILES_FOR_TEST, STRONG_FOR_TEST};
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = Some(Default::default()));
        let authored =
            |workspace: &Path| workspace.join(AUTHORED_DIRECTORY).join("src/example.mjs");
        let (source_root, workspace, _) = frontend_fixture();
        let asserts =
            "import assert from 'node:assert';\nexport const check = (value) => assert(value);\n";
        for root in [&source_root, &workspace] {
            fs::write(root.join("src/check.mjs"), asserts).unwrap();
        }
        let project = discover_coverage_project(
            &source_root,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        let kept = prepare_javascript_frontend(&workspace, &project, "collector", "cache");
        let written = fs::read_to_string(source_root.join("src/example.mjs")).unwrap();
        let ran = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        let copy = fs::read_to_string(authored(&workspace)).unwrap();
        let tracked = fs::read_to_string(workspace.join("src/check.mjs")).unwrap();
        let untracked =
            fs::read_to_string(workspace.join(AUTHORED_DIRECTORY).join("src/check.mjs")).unwrap();
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);

        let (source_root, workspace, project) = frontend_fixture();
        // A directory, not empty, where the copy goes.
        fs::create_dir_all(authored(&workspace)).unwrap();
        fs::write(authored(&workspace).join("in-the-way"), "").unwrap();
        let blocked = prepare_javascript_frontend(&workspace, &project, "collector", "cache");
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = None);
        STRONG_FOR_TEST.with(|flag| flag.set(None));

        // The test's own assertion, and the source's.
        assert_eq!(kept.unwrap().assertion_calls, 2);
        assert_eq!(ran, written);
        assert_eq!(copy, written);
        assert!(
            tracked.contains("(\"node:assert.ok\", \"src/check.mjs:2:33\""),
            "{tracked}"
        );
        assert_eq!(untracked, asserts);
        assert!(blocked.is_err());
    }

    #[test]
    fn a_file_that_cannot_be_restored_or_written_leaves_no_temporary_behind() {
        let root = temporary("unwritable");
        assert!(restore_cached_file(&root.join(too_long()), b"cached\n", None).is_err());
        // A cache naming the root names nowhere a file can go.
        assert!(matches!(
            restore_cached_file(Path::new("/"), b"cached\n", None),
            Err(JavascriptFrontendError::UnsafeSourcePath(path)) if path == "/"
        ));
        assert!(atomic_write(&root.join(too_long()).join("a.js"), b"x").is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        // A directory that is not there yet is made.
        atomic_write(&root.join("new/a.js"), b"x").unwrap();
        assert_eq!(fs::read_to_string(root.join("new/a.js")).unwrap(), "x");
        // One under a file cannot be.
        fs::write(root.join("file"), "a file").unwrap();
        assert!(restore_cached_file(&root.join("file/dir/a.js"), b"cached\n", None).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_description_names_a_link_and_an_error() {
        let root = temporary("ancestors-link");
        std::os::unix::fs::symlink(&root, root.join("link")).unwrap();
        let described = describe_ancestors(&root.join("link/child"));
        assert!(described.contains("link=link"), "{described}");
        let described = describe_ancestors(&root.join(too_long()));
        assert!(described.contains(" -> "), "{described}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_source_path_that_leaves_the_workspace_is_refused() {
        let workspace = Path::new("/w");
        for file in [
            "/etc/passwd",
            "../outside.js",
            "src/../../outside.js",
            "./a.js",
        ] {
            assert!(
                matches!(
                    checked_source_path(workspace, file),
                    Err(JavascriptFrontendError::UnsafeSourcePath(_))
                ),
                "{file}"
            );
        }
        assert_eq!(
            checked_source_path(workspace, "src/a.js").unwrap(),
            workspace.join("src/a.js")
        );
        assert_eq!(
            runtime_specifier(Path::new("src/a.js"), "runtime.mjs"),
            "../.supercov/node_modules/runtime.mjs"
        );
    }

    #[test]
    fn a_file_is_kept_as_its_author_wrote_it_the_first_time_only() {
        // A source is also in the source scope, where its assertions are
        // tracked in the text already instrumented: its authored copy is
        // still the text as written.
        let (source_root, workspace, project) = frontend_fixture();
        let written = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        assert!(
            project
                .source_scope
                .entries
                .iter()
                .any(|entry| entry.file == "src/example.mjs")
        );
        assert_ne!(
            fs::read_to_string(workspace.join("src/example.mjs")).unwrap(),
            written
        );
        assert_eq!(
            fs::read_to_string(authored_path(&workspace, Path::new("src/example.mjs"))).unwrap(),
            written
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    #[test]
    fn a_corrupt_cache_artifact_is_not_restored() {
        let workspace = temporary("corrupt-cache");
        fs::write(workspace.join("artifact"), "corrupt").unwrap();
        let cache = JavascriptFrontendCache {
            schema_version: FRONTEND_CACHE_SCHEMA_VERSION,
            key: "key".into(),
            images: false,
            assertion_calls: 0,
            artifacts: vec![JavascriptFrontendCacheArtifact {
                path: "src/a.js".into(),
                cache_file: "artifact".into(),
                sha256: format!("{:x}", Sha256::digest(b"whole")),
            }],
        };
        assert!(matches!(
            load_cached_javascript_frontend(&workspace, &cache, UNIX_EPOCH),
            Err(JavascriptFrontendError::UnsafeSourcePath(message))
                if message == "corrupt frontend cache artifact artifact"
        ));
        assert!(!workspace.join("src/a.js").exists());
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn a_map_whose_first_segment_is_a_far_column_still_maps_the_directive_line() {
        for mappings in ["+BAAA", "/BAAA"] {
            let inlined = inline_instrumentation_map(
                "a();\nb();\n",
                Some(&serde_json::json!({ "version": 3, "mappings": mappings })),
                Path::new("/p/a.js"),
                "a();\nb();\n",
            )
            .unwrap()
            .0;
            let encoded = inlined.rsplit("base64,").next().unwrap().trim_end();
            use base64::Engine as _;
            let map: serde_json::Value = serde_json::from_slice(
                &base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(map["mappings"], format!("{mappings};;;AAAA"));
        }
    }

    #[test]
    fn a_source_map_directive_that_runs_on_is_kept() {
        let bytes = b"code();\n//# sourceMappingURL=a.map\rcode();\n".to_vec();
        assert_eq!(strip_source_map_reference(bytes.clone()), bytes);
        assert_eq!(
            strip_source_map_reference(b"code();\n//# sourceMappingURL=a.map\r\n".to_vec()),
            b"code();\n"
        );
    }

    #[test]
    fn a_runtime_that_does_not_parse_is_carried_as_written() {
        // One the parser gives up on, and one it reads with an error.
        for body in ["const a = {;", "const a;"] {
            let source = format!("{body}\nexport {{ a }};\n");
            assert_eq!(compact_runtime(&source), source);
        }
        assert_eq!(compact_runtime("const a = 1;\n"), "const a = 1;\n");
    }

    #[test]
    fn a_typed_name_of_another_value_is_not_a_helper() {
        let global = "globalThis.__SUPERCOV_DIRECT_RUNTIME__";
        assert_eq!(
            helper_declaration(
                "var h_1: typeof import(\"./r.mjs\").mcdcBegin = other.mcdcBegin;",
                "h_1",
                global,
                true
            ),
            None
        );
    }

    #[test]
    fn a_map_shorter_than_the_code_is_left_as_it_is() {
        let source = "export function f(a: boolean, b: boolean) {\n  return a && b;\n}\n";
        let mut output =
            instrument_with_import_policy(source, "src/a.ts", "./capability.mjs", false).unwrap();
        assert!(output.runtime.is_some());
        let mut runtime_only = output.clone();
        // No runtime to load, or no helper to load it before: nothing goes in.
        let mut unprobed = output.clone();
        unprobed.runtime = None;
        bootstrap_loader(&mut unprobed, Path::new("src/a.ts"), false);
        assert_eq!(unprobed.code, output.code);
        bootstrap_runtime(&mut unprobed, "runtime", false, false, None);
        assert_eq!(unprobed.code, output.code);
        let mut helperless = output.clone();
        let begin = helperless.runtime.as_ref().unwrap().mcdc_begin.clone();
        helperless.code = helperless.code.replace(&begin, "renamed");
        let before = helperless.code.clone();
        bootstrap_loader(&mut helperless, Path::new("src/a.ts"), false);
        assert_eq!(helperless.code, before);
        // Past the last line the map has, the map has nothing to move.
        output.map.as_mut().unwrap()["mappings"] = serde_json::Value::from("");
        output.code = format!("\n\n\n{}", output.code);
        bootstrap_loader(&mut output, Path::new("src/a.ts"), false);
        assert_eq!(output.map.as_ref().unwrap()["mappings"], "");
        assert!(
            output
                .code
                .contains(crate::js_instrumenter::RUNTIME_LOADER_START)
        );
        runtime_only.map.as_mut().unwrap()["mappings"] = serde_json::Value::from("");
        runtime_only.code = format!("\n\n\n{}", runtime_only.code);
        bootstrap_runtime(
            &mut runtime_only,
            "const runtime = 1;\nexport { runtime };\n",
            true,
            true,
            None,
        );
        assert_eq!(runtime_only.map.as_ref().unwrap()["mappings"], "");
        assert!(runtime_only.code.contains("const runtime = 1;"));
    }

    #[test]
    fn playwright_is_linked_from_the_directory_of_a_nested_config() {
        // The project's own Playwright sits beside a config in a directory
        // of its own, where the runtime cannot find it from the workspace.
        let workspace = std::env::temp_dir().join(format!("supercov-playwright-link-{}", unique()));
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("package.json"), "{\"type\":\"module\"}\n").unwrap();
        fs::write(workspace.join("src/a.mjs"), "export const a = 1;\n").unwrap();
        fs::create_dir_all(workspace.join("e2e/node_modules/@playwright/test")).unwrap();
        let mut project = discover_coverage_project(
            &workspace,
            &BTreeMap::new(),
            &["node".into(), "--test".into()],
        )
        .unwrap();
        project.playwright_module = "@playwright/test".into();
        project.playwright_config = Some(project.root.join("e2e/playwright.config.ts"));
        let runtime = workspace.join(".supercov/node_modules");
        fs::create_dir_all(&runtime).unwrap();
        link_playwright_package(&workspace, &project, &runtime);
        assert!(runtime.join("@playwright/test").is_dir());
        // A runtime directory that cannot hold the link gets none.
        let blocked = workspace.join("blocked");
        fs::write(&blocked, "").unwrap();
        link_playwright_package(&workspace, &project, &blocked);
        assert!(blocked.is_file());
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn embedded_runtime_contains_every_declared_shim() {
        for (name, bytes) in RUNTIME_FILES {
            assert!(!bytes.is_empty(), "embedded runtime is empty: {name}");
        }
        let runtime = RUNTIME_FILES
            .iter()
            .find(|(name, _)| *name == "runtime.mjs")
            .unwrap()
            .1;
        assert!(
            std::str::from_utf8(runtime)
                .unwrap()
                .contains(RUNTIME_INSTANCE_MARKER)
        );
    }

    /// The script is one text for every run, whose digest its first line has
    /// beside the run's collector, and holds each file a process may load of
    /// Supercov that is no program or preload.
    #[test]
    fn the_files_processes_load_are_one_script() {
        let script = own_script("collector-1");
        let (head, body) = script.split_once("*/ ").unwrap();
        assert_eq!(
            head,
            format!("/*{:x} collector-1", Sha256::digest(body.as_bytes()))
        );
        assert!(own_script("collector-2").ends_with(&format!(" collector-2*/ {body}")));
        assert!(!body.contains(&format!(
            "runtimeInstanceToken = \"{RUNTIME_INSTANCE_MARKER}\""
        )));
        assert!(!body.contains("\nexport {") && !body.contains("sourceMappingURL=a"));
        for (name, _) in RUNTIME_FILES {
            let there = body.contains(&format!("\n\"./{name}\": function ("));
            let wanted = *name == "runtime.mjs"
                || (name.ends_with(".cjs") && !NOT_IN_OWN_SCRIPT.contains(name));
            assert_eq!(there, wanted, "{name}");
        }
    }

    /// The collector's id replaces the runtime's marker in either quote;
    /// text with no marker has nothing to isolate.
    #[test]
    fn a_runtime_is_isolated_by_its_marker_in_either_quote() {
        let double = format!("let runtimeInstanceToken = \"{RUNTIME_INSTANCE_MARKER}\";\n");
        let single = format!("let runtimeInstanceToken = '{RUNTIME_INSTANCE_MARKER}';\n");
        assert_eq!(
            isolate_runtime(&double, "c1").unwrap(),
            "/* eslint-disable */\nlet runtimeInstanceToken = \"c1\";\n"
        );
        assert_eq!(
            isolate_runtime(&single, "c2").unwrap(),
            "/* eslint-disable */\nlet runtimeInstanceToken = 'c2';\n"
        );
        assert_eq!(isolate_runtime("let x = 1;\n", "c3"), None);
    }

    /// Only a last line that is a source-map directive is taken off.
    #[test]
    fn only_a_trailing_source_map_directive_is_stripped() {
        let strip = |text: &str| {
            String::from_utf8(strip_source_map_reference(text.as_bytes().to_vec())).unwrap()
        };
        assert_eq!(strip("a();\n//# sourceMappingURL=a.js.map\n"), "a();\n");
        assert_eq!(strip("a();\n//# sourceMappingURL=a.js.map\r\n"), "a();\n");
        assert_eq!(strip("a();\n//# sourceMappingURL=a.js.map"), "a();\n");
        assert_eq!(
            strip("a();\n//# sourceMappingURL=a.js.map\nb();\n"),
            "a();\n//# sourceMappingURL=a.js.map\nb();\n"
        );
        assert_eq!(strip("a();\n"), "a();\n");
    }

    /// The inlined map is shifted past banner lines, its first column mapped
    /// where there is no shebang, and its directive line mapped.
    #[test]
    fn an_inlined_map_is_shifted_past_banners_and_maps_its_last_line() {
        use base64::Engine as _;
        let mappings = |code: &str, map: &str| {
            let inlined = inline_instrumentation_map(
                code,
                Some(&serde_json::json!({"version": 3, "mappings": map})),
                Path::new("src/a.js"),
                "original\n",
            )
            .unwrap()
            .0;
            let encoded = inlined.rsplit_once("base64,").unwrap().1.trim_end();
            let map: serde_json::Value = serde_json::from_slice(
                &base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(map["sources"], serde_json::json!(["src/a.js"]));
            assert_eq!(map["sourcesContent"], serde_json::json!(["original\n"]));
            map["mappings"].as_str().unwrap().to_owned()
        };
        assert_eq!(mappings("a;\nb;\n", "AAAA;AACA"), "AAAA;AACA;;AAAA");
        assert_eq!(
            mappings("/* eslint-disable */\na;\n", "AAAA"),
            "AAAA,C;AAAA;;AAAA"
        );
        assert_eq!(
            mappings(
                "#!/usr/bin/env node\n/* eslint-disable */\nx\n",
                "AAAA;AACA"
            ),
            ";AAAA;AACA;;AAAA"
        );
        // Nothing mapped: no position to add.
        assert_eq!(mappings("x\n", ""), "");
        // Already past the directive line.
        assert_eq!(mappings("x", ";;;;;;"), "AAAA,C;;;;;;");
        assert!(inline_instrumentation_map("x", None, Path::new("a.js"), "x").is_none());
        assert!(
            inline_instrumentation_map("x", Some(&serde_json::json!({})), Path::new("a.js"), "x")
                .is_none()
        );
    }

    /// Sprockets directives go back to the top with the map moved under
    /// them, unless a moved line carries a mapping, which drops the map.
    #[test]
    fn sprockets_directives_go_back_to_the_top_with_their_map() {
        let source = "//= require a\n//= link b\nexport const x = 1;\n";
        let fresh = || {
            crate::js_instrumenter::instrument_candidate(source, "app/assets/config/manifest.js")
                .unwrap()
        };
        let lines_of = |code: &str| code.split('\n').map(str::to_owned).collect::<Vec<_>>();
        // Already first: left as it is.
        let mut first = fresh();
        let before = first.clone();
        first.code = format!(
            "//= require a\n//= link b\n{}",
            first.code.replace("//= require a\n//= link b\n", "")
        );
        let as_first = first.code.clone();
        keep_directives_first(source, &mut first);
        assert_eq!(first.code, as_first);
        // Below a runtime line: moved up, and the map with them.
        let mut below = before.clone();
        below.code = format!("RUNTIME;\n{as_first}");
        below.map = Some(serde_json::json!({"version": 3, "mappings": "AAAA;;;CACA"}));
        keep_directives_first(source, &mut below);
        let lines = lines_of(&below.code);
        assert_eq!(&lines[..3], ["//= require a", "//= link b", "RUNTIME;"]);
        // One segment per line of the code, the empty ones past the end too.
        assert_eq!(
            below.map.as_ref().unwrap()["mappings"]
                .as_str()
                .unwrap()
                .trim_end_matches(';'),
            ";;AAAA;CACA"
        );
        // A moved line that carries a mapping: the map goes.
        let mut mapped = before.clone();
        mapped.code = format!("RUNTIME;\n{as_first}");
        mapped.map = Some(serde_json::json!({"version": 3, "mappings": "AAAA;CACA"}));
        keep_directives_first(source, &mut mapped);
        assert!(mapped.map.is_none());
        assert_eq!(
            &lines_of(&mapped.code)[..2],
            ["//= require a", "//= link b"]
        );
        // Directives the output lost, or a source with none: nothing moves.
        let mut lost = before.clone();
        lost.code = "RUNTIME;\nexport const x = 1;\n".into();
        keep_directives_first(source, &mut lost);
        assert_eq!(lost.code, "RUNTIME;\nexport const x = 1;\n");
        let mut plain = before;
        plain.code = "RUNTIME;\n//= require a\n".into();
        keep_directives_first("export const x = 1;\n", &mut plain);
        assert_eq!(plain.code, "RUNTIME;\n//= require a\n");
    }

    /// A helper's declaration is found by its value, typed or not.
    #[test]
    fn a_helper_declaration_is_found_by_its_value() {
        assert_eq!(
            helper_declaration("const a = g.mcdcBegin, b = 1;", "a", "g", false),
            Some(6)
        );
        assert_eq!(
            helper_declaration("ab = 1;\nconst a = g.mcdcBegin;\n", "a", "g", false),
            Some(14)
        );
        let typed = "const a: typeof import(\"x\").mcdcBegin = g.mcdcBegin;";
        assert_eq!(helper_declaration(typed, "a", "g", true), Some(6));
        assert_eq!(helper_declaration(typed, "a", "g", false), None);
        assert_eq!(
            helper_declaration("const a = h.mcdcBegin;", "a", "g", true),
            None
        );
    }

    /// A cached artifact is used only where its paths stay inside, its
    /// cache file is named by its digest, and its bytes still match it.
    #[test]
    fn a_cached_artifact_is_used_only_when_every_check_holds() {
        let root = std::env::temp_dir().join(format!(
            "supercov-frontend-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(FRONTEND_CACHE_DIRECTORY)).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        let contents = b"export {};\n";
        let sha = format!("{:x}", Sha256::digest(contents));
        std::fs::write(root.join(FRONTEND_CACHE_DIRECTORY).join(&sha), contents).unwrap();
        let artifact =
            |path: &str, cache_file: String, sha256: String| JavascriptFrontendCacheArtifact {
                path: path.into(),
                cache_file,
                sha256,
            };
        let cached = format!("{FRONTEND_CACHE_DIRECTORY}/{sha}");
        assert!(valid_cached_artifact(
            &root,
            &artifact("src/a.js", cached.clone(), sha.clone())
        ));
        let other = "0".repeat(64);
        for (case, bad) in [
            (
                "parent path",
                artifact("../a.js", cached.clone(), sha.clone()),
            ),
            ("empty path", artifact("", cached.clone(), sha.clone())),
            (
                "misnamed cache file",
                artifact(
                    "src/a.js",
                    format!("{FRONTEND_CACHE_DIRECTORY}/x"),
                    sha.clone(),
                ),
            ),
            (
                "short digest",
                artifact(
                    "src/a.js",
                    format!("{FRONTEND_CACHE_DIRECTORY}/{}", &sha[1..]),
                    sha[1..].to_owned(),
                ),
            ),
            (
                "upper-case digest",
                artifact(
                    "src/a.js",
                    format!("{FRONTEND_CACHE_DIRECTORY}/{}", sha.to_uppercase()),
                    sha.to_uppercase(),
                ),
            ),
            (
                "no cache file",
                artifact(
                    "src/a.js",
                    format!("{FRONTEND_CACHE_DIRECTORY}/{other}"),
                    other.clone(),
                ),
            ),
        ] {
            assert!(!valid_cached_artifact(&root, &bad), "{case}");
        }
        std::fs::write(root.join(FRONTEND_CACHE_DIRECTORY).join(&sha), b"changed").unwrap();
        assert!(
            !valid_cached_artifact(&root, &artifact("src/a.js", cached, sha)),
            "changed bytes"
        );
    }

    #[test]
    fn each_javascript_frontend_error_says_what_failed() {
        use super::JavascriptFrontendError as E;
        let messages = [
            E::Io {
                path: std::path::PathBuf::from("src/a.js"),
                source: std::io::Error::other("disk full"),
            },
            E::Instrument {
                file: "src/a.js".into(),
                source: crate::js_instrumenter::CandidateError::Internal("boom".into()),
            },
            E::Serialize(serde_json::from_str::<u8>("x").unwrap_err()),
            E::UnsafeSourcePath("../a.js".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "src/a.js: disk full",
                "failed to instrument src/a.js: an internal error: boom",
                "failed to serialize manifest: expected value at line 1 column 1",
                "unsafe source path: ../a.js",
            ]
        );
    }

    /// A Next.js app under Playwright, a copy prepared the way a run
    /// prepares it.
    fn next_app() -> (PathBuf, PathBuf, CoverageProject) {
        let source_root = temporary("next-source");
        let workspace = temporary("next-workspace");
        let files = [
            (
                "package.json",
                "{\"type\":\"module\",\"dependencies\":{\"next\":\"15.0.0\"}}\n",
            ),
            ("playwright.config.ts", "export default {};\n"),
            (
                "app/page.js",
                "import{one}from\"./one.mjs\"\nexport const page = () => one();\n",
            ),
            ("app/one.mjs", "export const one = () => 1;\n"),
            ("app/legacy.cjs", "module.exports = (a) => (a ? 1 : 0);\n"),
            ("app/plain.js", "globalThis.plain = (a) => (a ? 1 : 0);\n"),
            ("app/empty.js", ""),
            (
                "app/checked.mjs",
                "import assert from \"node:assert\";\nexport const checked = (a) => {\n  assert.ok(a);\n  return a;\n};\n",
            ),
            (
                "public/sw.js",
                "self.addEventListener(\"fetch\", () => {});\n",
            ),
            ("tools/package.json", "{}\n"),
            (
                "web/package.json",
                "{\"dependencies\":{\"next\":\"15.0.0\"}}\n",
            ),
            ("web/public/worker.mjs", "export const work = () => 1;\n"),
            ("web/lib/util.mjs", "export const util = () => 1;\n"),
            ("tools/build.mjs", "export const build = () => 1;\n"),
            (
                "tests/app.spec.ts",
                "import { test } from \"@playwright/test\";\ntest(\"loads\", async () => {});\n",
            ),
        ];
        for root in [&source_root, &workspace] {
            for (path, text) in files {
                let path = root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
        }
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        // Roots named whole, so a served `public/` is among the sources.
        let environment = BTreeMap::from([(
            crate::source_discovery::SOURCE_ROOTS_VARIABLE.to_owned(),
            "app,web,tools".to_owned(),
        )]);
        let project = discover_coverage_project(
            &source_root,
            &environment,
            &["npx".into(), "playwright".into(), "test".into()],
        )
        .unwrap();
        (source_root, workspace, project)
    }

    /// The ES modules Next.js bundles import the one shared browser
    /// runtime: by extension, or by an `import` or `export` line, however
    /// it is spaced. A CommonJS script, a script of neither, an empty file,
    /// a file Next serves as it is from `public/`, and one outside any Next
    /// app carry their own. A source that also makes assertions is kept as
    /// written once.
    #[test]
    fn the_modules_next_bundles_share_one_browser_runtime() {
        let (source_root, workspace, project) = next_app();
        assert!(
            project
                .source_files
                .contains(&"web/public/worker.mjs".to_owned()),
            "{:?}",
            project.source_files
        );
        prepare_javascript_frontend(&workspace, &project, "collector", "cache").unwrap();
        let shared = |file: &str| {
            fs::read_to_string(workspace.join(file))
                .unwrap()
                .contains(SHARED_BROWSER_RUNTIME)
        };
        for file in [
            "app/page.js",
            "app/one.mjs",
            "app/checked.mjs",
            "web/lib/util.mjs",
        ] {
            assert!(
                shared(file),
                "{file}\n{}",
                fs::read_to_string(workspace.join(file)).unwrap()
            );
        }
        for file in [
            "app/legacy.cjs",
            "app/plain.js",
            "app/empty.js",
            "tools/build.mjs",
            "web/public/worker.mjs",
        ] {
            assert!(!shared(file), "{file}");
        }
        assert!(rewritten_files(&workspace).contains(&"app/checked.mjs".to_owned()));
        // A run restored from the cache gets the shared runtime back with
        // the modules that import it.
        let runtime = workspace
            .join(".supercov/node_modules")
            .join(SHARED_BROWSER_RUNTIME);
        let written = fs::read(&runtime).unwrap();
        fs::remove_file(&runtime).unwrap();
        let cache = read_javascript_frontend_cache(&workspace, "cache").unwrap();
        load_cached_javascript_frontend(&workspace, &cache, UNIX_EPOCH).unwrap();
        assert_eq!(fs::read(&runtime).unwrap(), written);
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
        // The shared runtime failing to be written stops the preparation,
        // naming it, wherever among the files written it falls.
        let failed = (1..120).find_map(|n| {
            let (source_root, workspace, project) = next_app();
            let prepared = crate::fault::during(&format!("fs.rename@{n}"), || {
                prepare_javascript_frontend(&workspace, &project, "collector", "cache")
            });
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
            prepared
                .err()
                .map(|error| error.to_string())
                .filter(|error| error.contains(SHARED_BROWSER_RUNTIME))
        });
        assert!(failed.is_some());
    }
}
