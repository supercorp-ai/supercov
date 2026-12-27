//! JavaScript source frontend for Rust-owned executions.
//!
//! What a run puts into its copy of a JavaScript project: the project's
//! sources, instrumented, its other files in the source scope with the
//! assertions they make tracked, and the small Node and browser runtime,
//! which goes under `.supercov`.
//!
//! What is made of a file depends on its text and on what is asked for of it,
//! not on the copy. So a run makes it while the rest of the project is copied
//! ([`JavascriptFrontend::make`]), takes what is the same from what the run
//! before it kept ([`crate::js_kept`]), and writes each file once, with the
//! permissions it has in the project ([`MadeFrontend::place`]).

use crate::fault_fs::{self as fs, OpenOptions};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Instant, SystemTime},
};

use serde::Serialize;

use crate::{
    evidence_archive::EvidenceArchiveEntry,
    js_instrumenter::{
        CandidateError, CandidateLimitation, CandidateOutput, INLINE_MAP,
        instrument_with_import_policy,
    },
    js_kept::{Asked, Kept, Made, Making, Part},
    project_discovery::CoverageProject,
    source_discovery::SourceLimitation,
    source_manifest::Files,
    threads::parallel_map_up_to,
    typescript_imports::TypeImports,
    workspace::{Ahead, TimedCopy},
};

const RUNTIME_INSTANCE_MARKER: &str = "__SUPERCOV_RUNTIME_INSTANCE__";
/// Where the runtime goes in the copy. Its files live under a node_modules
/// segment: Node attributes stack frames from node_modules paths to
/// dependency infrastructure, so deprecation warnings the user's own run
/// would suppress (Node's isInsideNodeModules check) stay suppressed when
/// Supercov's module hooks are on the call path.
const RUNTIME_DIRECTORY: &str = ".supercov/node_modules";
/// Each file Supercov rewrites, as its author wrote it, and the list of them.
/// A linter, formatter or type check run by the test command reads these
/// instead (register.mjs); both sit under node_modules, which none of them
/// walk into.
const AUTHORED_DIRECTORY: &str = ".supercov/node_modules/.authored";
const AUTHORED_LIST: &str = ".supercov/node_modules/authored-sources.json";
/// Of each file of that list how many bytes of its copy are code, and how many
/// it has with its map: a process that needs no map reads only the code
/// (moduleHooks.cjs).
const AUTHORED_SIZES: &str = ".supercov/node_modules/authored-sizes.json";
const CHANGED_DIRECTORY: &str = ".supercov/node_modules/.changed";
/// Where each copy's layout is kept (`inline_instrumentation_map`), apart
/// from the copy: the copy's own map is read by every tool that loads it, the
/// layout only by what reads V8's coverage of it (v8Coverage.cjs).
const LAYOUT_DIRECTORY: &str = ".supercov/node_modules/.layout";
/// The project's TypeScript files, for the test runner that translates them
/// once for all its processes (nodeTypes.cjs).
const TYPESCRIPT_LIST: &str = ".supercov/node_modules/typescript-sources.json";
const PLAYWRIGHT_CONFIG: &str = ".supercov/playwright.config.mjs";
/// The one of the runtime's files that goes by the project
/// (`playwright_adapter`).
const PLAYWRIGHT_ADAPTER: &str = "playwright.mjs";
const VITEST_CONFIG: &str = ".supercov/vitest.config.mjs";
/// Every runtime file the frontend writes, embedded by its name.
macro_rules! runtime_files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../runtime-assets/javascript/", $name)))),*]
    };
}
const RUNTIME_FILES: &[(&str, &str)] = runtime_files![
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
    "typeChecks.cjs",
    "v8Coverage.cjs",
    "v8CoverageHook.cjs",
    "vitest.mjs",
    "vitestBrowser.mjs",
    "vitestCache.cjs",
    "vitestHooks.cjs",
    "vitestReporter.mjs",
    "vitestStrong.mjs",
    "vitestStrongReporter.mjs",
    "vitestStrongSpawner.mjs",
];

/// Where the setup phase spends its time.
///
/// The timings line reports `setup` as one number, and one number cannot say
/// which operation is slow: on a Windows runner it read 18.7 s for the same
/// two-file fixture that takes 0.4-0.6 s on macOS -- per-file syncs, as it
/// turned out. `SUPERCOV_PHASE_TIMING=1` prints these counters beside the
/// phase, so the next platform surprise is measured rather than guessed at.
struct SetupAccounting {
    /// The files something was made of: the run before this one kept the
    /// rest.
    files: AtomicU64,
    instrument_ns: AtomicU64,
    place_ns: AtomicU64,
    written: AtomicU64,
    bytes: AtomicU64,
    directories: AtomicU64,
    directory_retries: AtomicU64,
    directory_ns: AtomicU64,
}

static SETUP: SetupAccounting = SetupAccounting {
    files: AtomicU64::new(0),
    instrument_ns: AtomicU64::new(0),
    place_ns: AtomicU64::new(0),
    written: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
    directories: AtomicU64::new(0),
    directory_retries: AtomicU64::new(0),
    directory_ns: AtomicU64::new(0),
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
fn injected_instrumentation_error<T>() -> Result<T, CandidateError> {
    Err(CandidateError::UnknownSourceType("injected".into()))
}

fn timed<T>(counter: &AtomicU64, operation: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = operation();
    account(counter, started);
    value
}

/// Counts a file of the copy written, of `bytes`.
fn count_written(bytes: usize) {
    SETUP.written.fetch_add(1, Ordering::Relaxed);
    SETUP.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
}

/// One line saying where the setup phase went, when `SUPERCOV_PHASE_TIMING=1`
/// asked for it.
pub(crate) fn setup_timing_detail() -> Option<String> {
    if std::env::var("SUPERCOV_PHASE_TIMING").as_deref() != Ok("1") {
        return None;
    }
    Some(format!(
        "setup detail instrument={:.1}ms place={:.1}ms | files={} written={} bytes={} | \
directories={} retries={} directory-wait={:.1}ms",
        accounted_ms(&SETUP.instrument_ns),
        accounted_ms(&SETUP.place_ns),
        counted(&SETUP.files),
        counted(&SETUP.written),
        counted(&SETUP.bytes),
        counted(&SETUP.directories),
        counted(&SETUP.directory_retries),
        accounted_ms(&SETUP.directory_ns),
    ))
}

#[derive(Debug)]
pub(crate) enum JavascriptFrontendError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Instrument {
        file: String,
        source: CandidateError,
    },
    UnsafeSourcePath(String),
}

impl std::fmt::Display for JavascriptFrontendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Instrument { file, source } => {
                write!(formatter, "failed to instrument {file}: {source}")
            }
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

/// Where the authored text of the rewritten project file `file` is kept.
pub(crate) fn authored_path(workspace: &Path, file: &Path) -> PathBuf {
    workspace.join(AUTHORED_DIRECTORY).join(file)
}

/// Where the text a tool of the command gave the rewritten project file
/// `file` is kept, beside the instrumented copy and never over it.
pub(crate) fn changed_path(workspace: &Path, file: &Path) -> PathBuf {
    workspace.join(CHANGED_DIRECTORY).join(file)
}

/// The directory of every such text.
pub(crate) fn changed_directory(workspace: &Path) -> PathBuf {
    workspace.join(CHANGED_DIRECTORY)
}

/// A list this run left beside its runtime, empty where it left none.
fn list_beside_the_runtime<T: serde::de::DeserializeOwned>(workspace: &Path, name: &str) -> Vec<T> {
    fs::read(workspace.join(name))
        .ok()
        .and_then(|contents| serde_json::from_slice(&contents).ok())
        .unwrap_or_default()
}

/// The project files that are in the copy as this run rewrote them. One that
/// the command has made again since (`node gen.mjs && biome check`) is what
/// the command made of it, and what its author had written is out of date.
pub(crate) fn rewritten_files(workspace: &Path) -> Vec<String> {
    let files = list_beside_the_runtime::<String>(workspace, AUTHORED_LIST);
    // Two for each: how long its code is, and how long it is with its map.
    let sizes = list_beside_the_runtime::<u64>(workspace, AUTHORED_SIZES);
    let as_written = |(at, file): &(usize, String)| {
        sizes.get(at * 2 + 1).is_none_or(|size| {
            fs::metadata(workspace.join(file)).is_ok_and(|now| now.len() == *size)
        })
    };
    let files = files.into_iter().enumerate().filter(as_written);
    files.map(|(_, file)| file).collect()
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

/// The `bunfig.toml` that is `source` with the adapter loaded before the
/// preloads it names; none for one that names none. Bun loads configured
/// preloads before BUN_OPTIONS, and its first import of bun:test captures the
/// native exports, so the adapter must precede it. A malformed config is left
/// to the runner: a Node-only command may share a project with Bun without
/// ever reading its config.
fn with_bun_adapter(source: &str, adapter: &str) -> Option<String> {
    let mut document = source.parse::<toml_edit::DocumentMut>().ok()?;
    let changed = prepend_bun_adapter(document.get_mut("preload"), adapter);
    let changed = prepend_bun_adapter(
        document
            .get_mut("test")
            .and_then(|test| test.get_mut("preload")),
        adapter,
    ) || changed;
    changed.then(|| document.to_string())
}

#[cfg(not(windows))]
fn create_directory_all(path: &Path) -> Result<(), JavascriptFrontendError> {
    SETUP.directories.fetch_add(1, Ordering::Relaxed);
    timed(&SETUP.directory_ns, || {
        // fault-site: javascript-frontend.create-directory-all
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

/// `file` as a path inside the project, or refused. Discovery names only
/// such paths; a test fault (`javascript-source-path`) stands in for one
/// that is not, so the place that refuses one runs under test.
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

/// Whether a file is TypeScript, by its name.
fn is_typescript(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("ts" | "tsx" | "mts" | "cts")
    )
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
    Some((format!("{code}{INLINE_MAP}{encoded}\n"), layout))
}

/// The files a Node process may load of Supercov, as one script whose code
/// V8 gives and takes back (`v8CoverageHook.cjs`): an object of functions by
/// name, each what Node makes of a CommonJS file.
const OWN_SCRIPT: &str = "own.cjs";
/// The global names those files read, which are parameters of the script. V8
/// looks a global name up anew wherever one is read, until the function that
/// reads it has run some times, and most of theirs run a few times in a
/// process. And a test can replace any of them, or take it away; or what one
/// of `OWN_SCRIPT_COPIES` holds, which the script has a copy of.
const OWN_SCRIPT_GLOBALS: &str = "Array, ArrayBuffer, Boolean, Buffer, Date, Error, Function, \
     Int32Array, JSON, Map, Math, Number, Object, Promise, Proxy, Reflect, RegExp, Set, String, \
     Symbol, TypeError, URL, URLSearchParams, Uint32Array, Uint8Array, WeakMap, WeakSet, \
     globalThis, process, queueMicrotask";
const OWN_SCRIPT_COPIES: [&str; 3] = ["JSON", "Math", "Reflect"];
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
    let copies = OWN_SCRIPT_COPIES
        .map(|name| {
            format!("Object.defineProperties({{}}, Object.getOwnPropertyDescriptors({name}))")
        })
        .join(", ");
    // One build of Supercov has one such text: its own digest stands for it.
    format!(
        "/*{} {collector_id}*/ (({OWN_SCRIPT_GLOBALS}) => (({}) => ({{\n{}}}))({copies}))({OWN_SCRIPT_GLOBALS})\n",
        env!("SUPERCOV_ENGINE_SOURCE_SHA256"),
        OWN_SCRIPT_COPIES.join(", "),
        without_comments(&own_functions())
    )
}

fn own_functions() -> String {
    RUNTIME_FILES
        .iter()
        .filter(|(name, _)| {
            (name.ends_with(".cjs") || *name == "runtime.mjs") && !NOT_IN_OWN_SCRIPT.contains(name)
        })
        .map(|(name, text)| {
            // The runtime is an ES module for browsers; here it is made what
            // `part` (processStart.cjs) makes of it, but for its collector,
            // which differs between runs of one text.
            let body = match text.rsplit_once("\nexport {") {
                Some((body, _)) => Cow::Owned(format!(
                    "\"use strict\";{}\nmodule.exports = directRuntimeApi;",
                    body.replacen(
                        &format!("\"{RUNTIME_INSTANCE_MARKER}\""),
                        "module.instance",
                        1,
                    )
                )),
                None => Cow::Borrowed(*text),
            };
            format!(
                "\"./{name}\": function (exports, require, module, __filename, __dirname) {{ {body}\n}},\n"
            )
        })
        .collect()
}

/// `script` without its lines of comments and the indentation of the rest,
/// two fifths of what each process of a run would read of ours. What a
/// template literal has on lines of its own is its text.
fn without_comments(script: &str) -> String {
    let (mut comment, mut literal) = (false, false);
    let mut code = String::with_capacity(script.len());
    for line in script.split_inclusive('\n') {
        let text = if literal { line } else { line.trim_start() };
        if !literal && (comment || text.starts_with("/*")) {
            comment = !text.contains("*/");
        } else if literal || !(text.is_empty() || text.starts_with("//")) {
            code.push_str(text);
            let marks = text.matches('`').count() - text.matches("\\`").count();
            literal ^= marks % 2 == 1;
        }
    }
    code
}

/// The runtime of the run whose collector `collector_id` names.
fn runtime_of(collector_id: &str) -> String {
    RUNTIME_FILES
        .iter()
        .find(|(name, _)| *name == "runtime.mjs")
        .and_then(|(_, text)| isolate_runtime(text, collector_id))
        .expect("the embedded runtime carries its instance marker")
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
        "selectNextV2",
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

/// Puts `lines`, which install the runtime, in a file that reads it from a
/// global, before the file reads it: above the declarations of its helpers.
/// The source map gains as many empty lines, so every mapped position still
/// holds.
fn install_before_helpers(output: &mut CandidateOutput, lines: &str) {
    let Some(found) = output
        .runtime
        .as_ref()
        .and_then(|binding| helper_declaration(&output.code, &binding.mcdc_begin))
    else {
        return;
    };
    let offset = output.code[..found]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let line = output.code[..offset].matches('\n').count();
    edit_mappings(&mut output.map, |mappings| {
        let mut mapped: Vec<&str> = mappings.split(';').collect();
        if line <= mapped.len() {
            let added = lines.matches('\n').count();
            mapped.splice(line..line, std::iter::repeat_n("", added));
        }
        Some(mapped.join(";"))
    });
    move_authored(&mut output.map, &output.code, offset, 0, lines);
    output.code.insert_str(offset, lines);
}

/// The line that has a file install the runtime by itself.
///
/// A source read by a process the preload never reached -- one started in a
/// container or VM the workspace is mounted into, by an SDK that passed on
/// none of Supercov's settings -- found no runtime and threw at its first
/// probe. Each source of a direct run first loads bootstrap.cjs from the
/// workspace it was loaded from, which installs the runtime there with the
/// run's settings and does nothing where the preload already has.
fn bootstrap_loader(relative: &Path, browser_capable: bool) -> String {
    let guard = if browser_capable {
        "if (globalThis.process?.versions?.node) "
    } else {
        ""
    };
    format!(
        "{guard}{}\n",
        crate::js_instrumenter::runtime_loader(&runtime_specifier(relative, "bootstrap.cjs"))
    )
}

/// What installs the runtime in a file a browser may load: a guarded copy of
/// it, which does nothing where a runtime is already installed, or an import
/// of the `shared` one.
///
/// A page's preload does not reach a worker: Actual's database worker, a
/// classic script in its built bundle, stopped on `Cannot read properties of
/// undefined (reading 'mcdcBegin')` and the application never started.
fn bootstrap_runtime(runtime_source: &str, shared: Option<&str>) -> String {
    match shared {
        Some(specifier) => format!("import {specifier:?};\n"),
        None => format!("(() => {{ {} }})();\n", installed_runtime(runtime_source)),
    }
}

/// The statements that install `runtime_source` where no runtime is.
fn installed_runtime(runtime_source: &str) -> String {
    // Supercov's own runtime ends by listing what it exports.
    let export_start = runtime_source
        .rfind("\nexport {")
        .expect("the runtime lists its exports");
    format!(
        "if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) {{\n{}\n}} if (globalThis.__supercovRuntime == null) globalThis.__supercovRuntime = globalThis.__SUPERCOV_DIRECT_RUNTIME__;",
        &runtime_source[..export_start]
    )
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
fn replace_keeping_map(output: &mut CandidateOutput, from: &str, to: &str) {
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
fn keep_directives_first(source: &str, output: &mut CandidateOutput) {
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
/// .mcdcBegin = <global>.mcdcBegin`.
fn helper_declaration(code: &str, name: &str) -> Option<usize> {
    // Spaced as the code generator prints it or as the copy of the author's
    // text inserts it, on one line: `h = g.mcdcBegin` or `h=g.mcdcBegin`.
    const VALUE: &str = "=globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin";
    code.match_indices(name).map(|(at, _)| at).find(|at| {
        let rest = &code[at + name.len()..];
        let declared = rest
            .split([',', ';', '\n'])
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        declared == VALUE || (declared.starts_with(':') && declared.ends_with(VALUE))
    })
}

const SHARED_BROWSER_RUNTIME: &str = "browser-runtime.mjs";

/// The shared fallback runtime: what the inline copy runs, once per page. In
/// Node the preload and the bootstrap loader install the runtime with the
/// run's settings, and this module, evaluated before a source's own body,
/// would come first, so there it does nothing.
fn shared_browser_runtime_source(runtime_source: &str) -> String {
    format!(
        "if (!globalThis.process?.versions?.node) (() => {{ {} }})();\n",
        installed_runtime(runtime_source)
    )
}

/// The sources Next.js bundles: those whose nearest `package.json` depends
/// on `next`, outside the `public/` it serves as they are. Only a bundled
/// module may import the shared browser runtime: a server that sends files
/// as they are cannot reach `.supercov/node_modules`, and a page whose
/// module failed to import ran none of its code.
fn next_bundled_sources(root: &Path, files: &[String]) -> BTreeSet<String> {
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
                    std::fs::read_to_string(root.join(current).join("package.json"))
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

/// The configuration Vitest runs with in the copy: the project's own, and
/// Supercov's setup and reporter.
fn vitest_config(workspace: &Path, project: &CoverageProject) -> String {
    let original = relocated_project_file(workspace, project, project.vitest_config.as_ref())
        .map(|path| path.display().to_string());
    let original = serde_json::to_string(&original).expect("plain data serializes");
    format!(
        "import {{ createRequire }} from 'node:module';\n\
         import {{ fileURLToPath, pathToFileURL }} from 'node:url';\n\
         // Resolve from the actual runner and original configuration, whose\n\
         // package may be nested and have no dependencies hoisted to the root.\n\
         // Resolving through Vitest's real entry also supports strict pnpm.\n\
         const discoveredConfig = {original};\n\
         // Node's own, which Vite does not rewrite: it bundles a config with\n\
         // all it imports by name on every run, and its `runner` loader runs\n\
         // what one imports as an ES module, CommonJS too.\n\
         const supercovImport = new Function('url', 'return import(url)');\n\
         const supercovRequire = createRequire(import.meta.url);\n\
         // A package's own, where Vitest started in one (runnerEntry.cjs).\n\
         const originalConfig = process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG || (process.__SUPERCOV_VITEST_PACKAGE_CONFIG__ ?? discoveredConfig);\n\
         // Beside this file, wherever that is: not in the working directory.\n\
         const supercovFile = (path) => resolve(dirname(fileURLToPath(import.meta.url)), path);\n\
         const supercovAnchors = [process.argv[1], originalConfig].filter(Boolean);\n\
         const supercovResolvers = [...supercovAnchors.map(file => createRequire(resolve(file))), supercovRequire];\n\
         const supercovLoadVite = async () => {{\n\
           for (const from of supercovResolvers) {{\n\
             let entry;\n\
             try {{\n\
               entry = createRequire(from.resolve('vitest')).resolve('vite');\n\
             }} catch {{\n\
               try {{ entry = from.resolve('vite'); }} catch {{ continue; }}\n\
             }}\n\
             // Vite 5 says on the terminal that this one is deprecated, and\n\
             // Vitest has the other loaded.\n\
             const loaded = entry.replace(/index\\.cjs$/, 'dist/node/index.js');\n\
             if (existsSync(loaded)) entry = loaded;\n\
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
         import {{ existsSync }} from 'node:fs';\n\
         import {{ dirname, resolve }} from 'node:path';\n\
         // The Vitest that runs, by its manifest, and its version.\n\
         const supercovVitest = () => {{\n\
           for (const from of supercovResolvers) {{\n\
             let manifest;\n\
             try {{ manifest = from.resolve('vitest/package.json'); }} catch {{ continue; }}\n\
             const vitest = createRequire(manifest);\n\
             const [major, minor] = vitest(manifest).version.split('.').map(Number);\n\
             return {{ manifest, vitest, major, minor }};\n\
           }}\n\
           return {{}};\n\
         }};\n\
         // The reporters Vitest takes where nothing names one: 5 tells which,\n\
         // and 4.1 has a quieter one for an agent that runs it.\n\
         const supercovDefaultReporters = async () => {{\n\
           const others = process.env.GITHUB_ACTIONS === 'true' ? ['github-actions'] : [];\n\
           const {{ manifest, vitest, major, minor }} = supercovVitest();\n\
           if (major > 4) return (await supercovImport(pathToFileURL(resolve(dirname(manifest), 'dist/config.js')).href)).configDefaults.reporters;\n\
           if (major === 4 && minor > 0 && (await supercovImport(pathToFileURL(vitest.resolve('std-env')).href)).isAgent) return ['agent', ...others];\n\
           return ['default', ...others];\n\
         }};\n\
         // Before 4 Vitest looks for a file of projects beside its\n\
         // configuration, which is this one, or in its root where it has none.\n\
         const supercovWorkspaceFile = () => {{\n\
           if (!(supercovVitest().major < 4)) return undefined;\n\
           const beside = originalConfig ? dirname(resolve(originalConfig)) : supercovFile(`../${{process.env.SUPERCOV_VITEST_PACKAGE ?? ''}}`);\n\
           return ['vitest.workspace', 'vitest.projects']\n\
             .flatMap(name => ['ts', 'mts', 'cts', 'js', 'mjs', 'cjs', 'json'].map(extension => resolve(beside, `${{name}}.${{extension}}`)))\n\
             .find(existsSync);\n\
         }};\n\
         const supercovNodeSetup = supercovStrong ? 'vitestStrong.mjs' : 'vitest.mjs';\n\
         const vite = viteNamespace.default ?? viteNamespace;\n\
         const {{ loadConfigFromFile, mergeConfig }} = vite;\n\
         // Browser Mode runs the test file in the browser, so the node setup --\n\
         // which reaches node:fs to write evidence -- cannot load there. Vite\n\
         // externalises it and the suite fails before collecting a test.\n\
         const supercovBrowserMode = (config) => Boolean(config?.test?.browser?.enabled);\n\
         const supercovSetupFile = (config) =>\n\
           supercovBrowserMode(config)\n\
             ? supercovFile('node_modules/vitestBrowser.mjs')\n\
             : supercovFile(`node_modules/${{supercovNodeSetup}}`);\n\
         // Evidence leaves the browser over Vitest's own command channel, so\n\
         // the command is registered only for the mode that uses it.\n\
         const supercovBrowserTest = (config) =>\n\
           supercovBrowserMode(config)\n\
             ? {{ browser: {{ commands: supercovBrowserCommands() }} }}\n\
             : {{}};\n\
         // A server finds each file in this copy that is there, and serves\n\
         // what lies around the project. A browser's is made from this file\n\
         // too, once there is one.\n\
         const serveFromCopy = (server) => {{\n\
           if (server) process.__SUPERCOV_SERVE_FROM_COPY__?.(server);\n\
         }};\n\
         // Child projects do not inherit root setupFiles. Resolve each project's\n\
         // environment after Vitest has loaded file/glob/inline configs and\n\
         // applied --project, preserving the runner's own config semantics.\n\
         const configureProjects = (projects) => {{\n\
           const nodeSetup = supercovFile(`node_modules/${{supercovNodeSetup}}`);\n\
           const browserSetup = supercovFile('node_modules/vitestBrowser.mjs');\n\
           for (const project of projects ?? []) {{\n\
             const test = project.config;\n\
             const browser = Boolean(test.browser?.enabled);\n\
             const setup = browser ? browserSetup : nodeSetup;\n\
             test.setupFiles = [setup, ...(test.setupFiles ?? []).filter(file => file !== nodeSetup && file !== browserSetup)];\n\
             test.maxConcurrency = 1;\n\
             if (browser) {{\n\
               const commands = supercovBrowserCommands();\n\
               test.browser.commands = {{ ...test.browser.commands, ...commands }};\n\
               // Browser instances can already exist when reporters initialize.\n\
               // Their parent generates the browser command exports.\n\
               const server = project.browser?.parent ?? project.browser;\n\
               if (server?.commands) Object.assign(server.commands, commands);\n\
               serveFromCopy(server?.vite);\n\
             }}\n\
             serveFromCopy(project.vite ?? project.server);\n\
           }}\n\
         }};\n\
         process.__SUPERCOV_VITEST_PROJECTS__ = configureProjects;\n\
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
           // By the loader the command names, as Vitest loaded this one.\n\
           const loaded = originalConfig ? await loadConfigFromFile(env, originalConfig, process.cwd(), undefined, undefined, process.__SUPERCOV_VITEST_CONFIG_LOADER__) : undefined;\n\
           const config = mergeConfig(loaded?.config ?? {{}}, {{\n\
             cacheDir: resolve(supercovFile('vitest-cache'), process.env.SUPERCOV_VITEST_PACKAGE ?? ''),\n\
             plugins: [{{ name: 'supercov:copy', configureServer: serveFromCopy }}],\n\
             test: {{ setupFiles: [supercovSetupFile(loaded?.config)], maxConcurrency: 1, ...supercovBrowserTest(loaded?.config) }},\n\
           }});\n\
           supercovSkipCoverageThresholds(config.test?.coverage);\n\
           const configuredReporters = loaded?.config?.test?.reporters;\n\
           config.test ??= {{}};\n\
           const workspace = config.test.projects || config.test.workspace ? undefined : supercovWorkspaceFile();\n\
           if (workspace) config.test.workspace = workspace;\n\
           config.test.reporters = supercovStrong\n\
             ? [new SupercovReporter(configureProjects)]\n\
             : configuredReporters\n\
             ? [...(Array.isArray(configuredReporters) ? configuredReporters : [configuredReporters]), new SupercovReporter(configureProjects)]\n\
             : [...await supercovDefaultReporters(), new SupercovReporter(configureProjects)];\n\
           return config;\n\
         }}\n"
    )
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

/// The Playwright adapter that is `text` for the module and the test API the
/// project's tests import.
fn playwright_adapter(text: &str, project: &CoverageProject) -> String {
    let mut adapter = text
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
    adapter.replace("/*__SUPERCOV_ADAPTER_EXPORTS__*/", &exports.join("\n"))
}

/// The configuration Playwright runs with in the copy: the project's own,
/// its paths in the copy, and Supercov's reporter.
fn playwright_config(project: &CoverageProject) -> String {
    // From the copy's root, as the copy is seen from where the config runs: a
    // test runner `docker exec` starts in a container the copy is mounted
    // into sees it elsewhere, and found no tests in the host's path.
    let discovered = project
        .playwright_config
        .as_ref()
        .map(|config| within_project(project, config))
        .map(|path| path.to_string_lossy().replace('\\', "/"));
    // A TypeScript config in a CommonJS package is transpiled to CommonJS and
    // imported here as its module namespace, `{ __esModule: true, default }`,
    // not as the config. Spreading the namespace lost `testDir`, `use` and
    // `webServer`, and Playwright found no tests. Only an explicitly marked
    // namespace is unwrapped; a config that merely has a `default` key is not.
    format!(
        "import './node_modules/register.mjs';\n\
         import {{ existsSync, readFileSync }} from 'node:fs';\n\
         import {{ createRequire }} from 'node:module';\n\
         import {{ dirname, isAbsolute, relative, resolve }} from 'node:path';\n\
         import {{ fileURLToPath, pathToFileURL }} from 'node:url';\n\
         const runtimeProjectRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');\n\
         // This Playwright's own, where it is another than the run found, or a\n\
         // directory without one (playwrightEntry.cjs).\n\
         const originalPath = process.env.SUPERCOV_PLAYWRIGHT_OWN_CONFIG ?? {discovered};\n\
         const originalFile = originalPath && !originalPath.endsWith('/') ? resolve(runtimeProjectRoot, originalPath) : undefined;\n\
         const originalDirectory = originalFile ? dirname(originalFile) : resolve(runtimeProjectRoot, originalPath);\n\
         // Playwright requires a config that is CommonJS and imports one that\n\
         // is a module. Importing a TypeScript config of a package without\n\
         // `\"type\": \"module\"` left its `import` statements in a module Node\n\
         // then ran as CommonJS (\"Cannot use import statement outside a\n\
         // module\", Playwright 1.60 on Node 24), so the wrapper loads the\n\
         // config the way Playwright itself would.\n\
         const originalIsModule = (() => {{\n\
           if (!originalFile || /\\.c[jt]s$/.test(originalFile)) return false;\n\
           if (/\\.m[jt]s$/.test(originalFile)) return true;\n\
           for (let folder = originalDirectory; ; folder = dirname(folder)) {{\n\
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
         if (originalFile && configArgument > 2 && process.argv[configArgument - 1] === '--config') process.argv[configArgument] = originalFile;\n\
         const original = !originalFile\n\
           ? {{}}\n\
           : originalIsModule\n\
           ? (await import(pathToFileURL(originalFile).href)).default\n\
           : createRequire(import.meta.url)(originalFile);\n\
         const configExport = original && original.__esModule === true && Object.prototype.hasOwnProperty.call(original, 'default') ? original.default : original;\n\
         const resolvedValue = typeof configExport === 'function' ? await configExport({{ command: 'test', mode: 'test' }}) : configExport;\n\
         const resolved = resolvedValue ?? {{}};\n\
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
             // Several configurations' together, each by its name.\n\
             if (process.env.SUPERCOV_PLAYWRIGHT_OWN_CONFIG !== undefined) {{\n\
               const before = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {{}};\n\
               const all = before.supercovConfigurations ?? (existsSync(file) ? {{ '': before }} : {{}});\n\
               text = JSON.stringify({{ supercovConfigurations: {{ ...all, [originalPath]: JSON.parse(text) }} }});\n\
             }}\n\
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
        discovered = serde_json::to_string(&discovered.unwrap_or_default())
            .expect("plain data serializes"),
    )
}

/// The commands a browser hands its evidence to Node with, in Vitest's
/// Browser Mode.
const VITEST_COMMANDS: &str = "import { appendFileSync, mkdirSync, readFileSync } from 'node:fs';\n\
import { resolve } from 'node:path';\n\
import { atomicWriteFileSync } from './node_modules/atomic.cjs';\n\
import { inferTestProvenance, testFileName } from './node_modules/provenance.cjs';\n\
// Browser Mode runs the test file in the browser, where none of this is\n\
// reachable: no node:fs to write evidence, no project root to relativise a\n\
// path against, no env to read. Vitest's own browser command channel carries\n\
// what the browser observed to node, which completes the same payload the node\n\
// setup writes -- so one contract keeps one implementation. The command is\n\
// awaited as part of the test, and node learns the test file from Vitest\n\
// rather than from the browser realm, which cannot be trusted to name it.\n\
const supercovEvidenceSuffix = /^[A-Za-z0-9._-]+$/;\n\
export function supercovBrowserCommands() {\n\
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
      const testFile = absolute ? testFileName(absolute) : undefined;\n\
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
      // Two packages' files can have one id.\n\
      const inPackage = (process.env.SUPERCOV_VITEST_PACKAGE ?? '').replace(/[^A-Za-z0-9]/g, character => '_' + character.charCodeAt(0));\n\
      const directory = resolve(evidenceDirectory, inPackage + suffix);\n\
      mkdirSync(directory, { recursive: true });\n\
      atomicWriteFileSync(resolve(directory, 'mcdc.json'), JSON.stringify(complete) + '\\n');\n\
    },\n\
    // The package Vitest started in, and a strong pass's job (strongJob.cjs):\n\
    // which mutant the browser switches on before the test file loads, and\n\
    // which of its tests run.\n\
    __supercovStart(context) {\n\
      const path = process.env['SUPERCOV_STRONG_JOB'];\n\
      const absolute = context.testPath;\n\
      const strong = path ? {\n\
        mutant: process.env['SUPERCOV_ACTIVE_MUTANT'] ?? '-',\n\
        file: absolute ? testFileName(absolute) : undefined,\n\
        job: JSON.parse(readFileSync(path, 'utf8')),\n\
      } : undefined;\n\
      return { package: process.env['SUPERCOV_VITEST_PACKAGE'], strong };\n\
    },\n\
    // The mutant passed its hit limit in the browser, which can write nothing.\n\
    __supercovMutantTimeout(context, mutant) {\n\
      const results = process.env['SUPERCOV_STRONG_RESULTS'];\n\
      if (results) appendFileSync(results + '.timeouts.jsonl', JSON.stringify({ mutant, attemptId: null, pass: 'main' }) + '\\n');\n\
    },\n\
  };\n\
}\n";

/// A file the run places in the copy itself: a source, or another file of
/// the source scope.
struct ProjectFile<'a> {
    file: &'a str,
    relative: &'a Path,
    text: Cow<'a, str>,
    asked: Asked,
}

/// The files of a project a run places in its copy itself, and what it makes
/// their copies with.
pub(crate) struct JavascriptFrontend<'a> {
    project: &'a CoverageProject,
    collector_id: &'a str,
    /// debug's karma bundles its sources with browserify and runs them in
    /// Chrome, where nothing had installed the runtime: every file failed on
    /// its first line ("reading 'mcdcBegin'"). An opaque child can start a
    /// browser even when the measured command is a unit-test runner.
    browser_suite: bool,
    /// The sources, then the rest, each by their names.
    files: Vec<ProjectFile<'a>>,
    /// Each `bunfig.toml` that names preloads, and its text.
    bun_configurations: Vec<(&'a str, &'a str)>,
    /// All that decides what is made of a file, but for its text and what is
    /// asked for of it.
    key: String,
    /// The runtime as a file a browser loads carries it.
    standalone_runtime: OnceLock<String>,
}

impl<'a> JavascriptFrontend<'a> {
    /// The files a run of `project` places itself, with the texts it
    /// captured of them.
    pub(crate) fn of(
        project: &'a CoverageProject,
        texts: &'a Files,
        collector_id: &'a str,
    ) -> Result<Self, JavascriptFrontendError> {
        let browser_suite = project.playwright_config.is_some() || project.browser_runner;
        // One copy of the browser fallback runtime that the ES modules Next.js
        // bundles import: a copy inlined in every source made a large app's
        // client JavaScript 12.8 MB instead of 4.8 MB.
        let bundled = if browser_suite {
            next_bundled_sources(&project.root, &project.source_files)
        } else {
            BTreeSet::new()
        };
        let mut imports = TypeImports::of(&project.root);
        let sources = project
            .source_files
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let scope = project
            .source_scope
            .entries
            .iter()
            .map(|entry| entry.file.as_str())
            .collect::<BTreeSet<_>>();
        let mut files = Vec::new();
        for (file, measured) in sources
            .iter()
            .map(|file| (*file, true))
            .chain(scope.difference(&sources).map(|file| (*file, false)))
        {
            // fault-site: javascript-frontend.of
            let relative = project_relative(file)?;
            let text = text_of(project, texts, relative, file, measured)?;
            files.extend(text.map(|text| ProjectFile {
                file,
                relative,
                text,
                asked: Asked {
                    measured,
                    elides: measured && is_typescript(relative) && imports.are_erased_in(file),
                    bundled: bundled.contains(file),
                    switched: measured && crate::js_instrumenter::is_switched(file),
                },
            }));
        }
        let bun_configurations = texts
            .iter()
            .map(|(file, text)| (file.as_str(), text.as_str()))
            .filter(|(file, text)| {
                let file = Path::new(file);
                file.ends_with("bunfig.toml")
                    && !crate::workspace::is_left_out(file)
                    && with_bun_adapter(text, "").is_some()
            })
            .collect();
        let key = serde_json::to_string(&(
            env!("CARGO_PKG_VERSION"),
            env!("SUPERCOV_ENGINE_SOURCE_SHA256"),
            project.root.display().to_string(),
            collector_id,
            crate::js_instrumenter::probe_options(),
            crate::metric_selection::selected().names(),
            &project.playwright_module,
            browser_suite,
        ))
        .expect("plain data serializes");
        Ok(Self {
            project,
            collector_id,
            browser_suite,
            files,
            bun_configurations,
            key,
            standalone_runtime: OnceLock::new(),
        })
    }

    /// The files it places, which the copy of the project leaves to it.
    pub(crate) fn placed(&self) -> BTreeSet<String> {
        self.files
            .iter()
            .map(|file| file.file)
            .chain(self.bun_configurations.iter().map(|(file, _)| *file))
            .map(str::to_owned)
            .collect()
    }

    /// Makes what the copy gets of each file, unless the run before this one
    /// `kept` it.
    pub(crate) fn make(
        self,
        kept: Option<Kept>,
    ) -> Result<MadeFrontend<'a>, JavascriptFrontendError> {
        let kept = kept.filter(|kept| kept.is_for(&self.key));
        let found = parallel_map_up_to(&self.files, self.files.len().div_ceil(16), |file| {
            kept.as_ref()?.made_of(file.file, &file.text, file.asked)
        });
        // Every file on its own, spread over the cores: a project's sources
        // were instrumented one after another, most of a second of every run.
        // Taken in their order, so the first error is the same each time.
        let missing = self
            .files
            .iter()
            .zip(&found)
            .filter(|(_, found)| found.is_none())
            .map(|(file, _)| file)
            .collect::<Vec<_>>();
        let made = parallel_map_up_to(&missing, missing.len().div_ceil(4), |file| {
            self.make_file(file)
        });
        SETUP
            .files
            .fetch_add(missing.len() as u64, Ordering::Relaxed);
        let anew = kept.is_none() || !missing.is_empty();
        let mut made = made.into_iter();
        let files = self
            .files
            .iter()
            .zip(found)
            .map(|(file, found)| {
                found
                    .map(Ok)
                    .or_else(|| made.next())
                    .expect("each file is found or made")
                    .map(|made| (file.file.to_owned(), made))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let measured = files
            .iter()
            .map(|(_, made)| made)
            .filter(|made| made.is_measured())
            .collect::<Vec<_>>();
        let limitations = limitations_of(self.project, &measured);
        let exclusions = [b"[", &joined(&measured, Part::Exclusions)[..], b"]"].concat();
        let (mutants, _) = crate::js_instrumenter::probe_options();
        let mutants = crate::mutant_list::javascript_list(
            mutants.then_some(crate::js_mutants::MUTANT_SET),
            &joined(&measured, Part::Mutants),
        );
        Ok(MadeFrontend {
            project: self.project,
            manifest: manifest_of(self.project, &measured, &limitations),
            mutants,
            exclusions,
            limitations: limitations.into_iter().map(|value| value.id).collect(),
            runtime: self.runtime(),
            bun_configurations: self.bun_configurations,
            files,
            key: self.key,
            anew,
        })
    }

    fn make_file(&self, file: &ProjectFile) -> Result<Made, JavascriptFrontendError> {
        let mut making = Making::of(&file.text);
        if file.asked.measured {
            self.instrument(file, &mut making)?;
        }
        // The assertions of a file that runs as written are tracked.
        if making.runs_as_written() {
            self.track_assertions(file, &mut making)?;
        }
        Ok(making.made(file.asked))
    }

    /// Instruments a source.
    fn instrument(
        &self,
        file: &ProjectFile,
        making: &mut Making,
    ) -> Result<(), JavascriptFrontendError> {
        let ProjectFile {
            file: name,
            relative,
            text,
            asked,
        } = file;
        let instrumented = timed(&SETUP.instrument_ns, || {
            crate::fault::or("instrument-source", injected_instrumentation_error, || {
                let capability_wrapper = runtime_specifier(relative, "capability.mjs");
                let mut output =
                    instrument_with_import_policy(text, name, &capability_wrapper, asked.elides)?;
                // A strong pass's file with no switch runs as written: the
                // instrumenter gives it back as it read it, with no runtime.
                let assertions = if output.runtime.is_some() {
                    crate::js_instrumenter::track_measured_assertions(
                        &mut output,
                        text,
                        name,
                        std::slice::from_ref(&self.project.playwright_module),
                    )?
                } else {
                    0
                };
                Ok((output, assertions))
            })
        });
        // A file Supercov cannot instrument runs as written, and nothing in
        // it is measured: the run says so.
        let mut unmeasured = |id: &str, reason: String| {
            making.limitations.push(CandidateLimitation {
                id: format!("{id}#{name}"),
                kind: "source-scope".into(),
                file: (*name).to_owned(),
                line: 1,
                column: 0,
                source: String::new(),
                reason: format!(
                    "Supercov {reason}; it runs as written and nothing in it is measured"
                ),
            });
        };
        let (mut output, assertions) = match instrumented {
            Ok(instrumented) => instrumented,
            // The suite may never load a file the parser rejects, and one
            // that does fails there as it would without Supercov.
            Err(CandidateError::Parse(messages)) => {
                let messages = messages.join("; ");
                unmeasured(
                    "javascript-file-not-parsed",
                    format!("could not parse this file ({messages})"),
                );
                return Ok(());
            }
            // A bug in Supercov, kept to this file.
            Err(error @ CandidateError::Internal(_)) => {
                unmeasured(
                    "javascript-file-not-instrumented",
                    format!("hit {error} instrumenting this file, a bug to report"),
                );
                return Ok(());
            }
            Err(source) => {
                return Err(JavascriptFrontendError::Instrument {
                    file: (*name).to_owned(),
                    source,
                });
            }
        };
        making.assertions = assertions;
        making.limitations = std::mem::take(&mut output.coverage_limitations);
        let decisions = std::mem::take(&mut output.decisions);
        making.set(
            Part::Decisions,
            in_order(decisions, |value| (value.line, value.column, &value.id)),
        );
        let points = std::mem::take(&mut output.points);
        making.set(
            Part::Points,
            in_order(points, |value| (value.line, value.column, &value.id)),
        );
        let branches = std::mem::take(&mut output.branches);
        making.set(
            Part::Branches,
            in_order(branches, |value| (value.line, value.column, &value.id)),
        );
        making.set(Part::Exclusions, items(&output.excluded_statements));
        if !output.mutants.is_empty() {
            let mutants = std::mem::take(&mut output.mutants);
            let stored = crate::mutant_list::stored(name, mutants);
            making.set(Part::Mutants, member(name, &stored));
        }
        // Only analysis leaves a source without one.
        let table = output
            .probe_table
            .take()
            .expect("an instrumented source carries its probe table");
        making.set(
            Part::Probes,
            member(
                &table.key,
                &crate::coverage_report::ProbeTableIds {
                    points: table.points,
                    decisions: table.decisions,
                    follows: table.follows,
                },
            ),
        );
        if output.runtime.is_none() {
            return Ok(());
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
        install_before_helpers(&mut output, &bootstrap_loader(relative, self.browser_suite));
        if self.browser_suite {
            let shared = (asked.bundled && is_es_module(relative, &output.code))
                .then(|| runtime_specifier(relative, SHARED_BROWSER_RUNTIME));
            install_before_helpers(
                &mut output,
                &bootstrap_runtime(self.standalone_runtime(), shared.as_deref()),
            );
        }
        keep_directives_first(text, &mut output);
        // The command can compile TypeScript itself (`npm test` may begin
        // with `tsc`), and a probe's own code is not the project's to have
        // type-checked: the banner exempts the file, while what it exports
        // keeps the types it has in the source.
        if is_typescript(relative) {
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
            &self.project.root.join(name),
            text,
        )
        .expect("the instrumenter gives every file a whole source map");
        making.set(Part::Code, code);
        making.set(Part::Layout, serde_json::Value::Object(layout).to_string());
        Ok(())
    }

    /// Tracks the assertions of a file that runs as its author wrote it.
    fn track_assertions(
        &self,
        file: &ProjectFile,
        making: &mut Making,
    ) -> Result<(), JavascriptFrontendError> {
        let ProjectFile {
            file: name,
            relative,
            text,
            asked,
        } = file;
        let capability_wrapper =
            (!asked.measured).then(|| runtime_specifier(relative, "capability.mjs"));
        let assertion_runtime = runtime_specifier(relative, "bootstrap.cjs");
        let instrumented =
            crate::fault::or("instrument-test", injected_instrumentation_error, || {
                crate::js_instrumenter::instrument_node_assertion_phases_with_runtime_imports(
                    text,
                    name,
                    std::slice::from_ref(&self.project.playwright_module),
                    capability_wrapper.as_deref(),
                    Some(&assertion_runtime),
                    true,
                )
            });
        match instrumented {
            Ok(output) => {
                if output.assertions > 0 || output.capability_imports > 0 {
                    making.assertions = output.assertions;
                    making.set(Part::Code, output.code);
                }
                Ok(())
            }
            // A test file the parser rejects is left as written; its runner
            // reports it, and it has no assertions to track.
            Err(CandidateError::Parse(_)) => Ok(()),
            Err(source) => Err(JavascriptFrontendError::Instrument {
                file: (*name).to_owned(),
                source,
            }),
        }
    }

    fn standalone_runtime(&self) -> &str {
        self.standalone_runtime
            .get_or_init(|| compact_runtime(&runtime_of(self.collector_id)))
    }

    /// The files of the runtime that go by the project, by their names.
    fn runtime(&self) -> Vec<(&'static str, String)> {
        let adapter = RUNTIME_FILES
            .iter()
            .filter(|(name, _)| *name == PLAYWRIGHT_ADAPTER)
            .map(|(name, text)| (*name, playwright_adapter(text, self.project)));
        let shared = self
            .files
            .iter()
            .any(|file| file.asked.bundled)
            .then(|| shared_browser_runtime_source(self.standalone_runtime()));
        adapter
            .chain(shared.map(|text| (SHARED_BROWSER_RUNTIME, text)))
            .collect()
    }
}

/// The files of the runtime every run of a project has alike -- all but those
/// [`JavascriptFrontend::runtime`] gives -- written from the run's start.
pub(crate) struct RuntimeFiles(Ahead<Result<(), JavascriptFrontendError>>);

impl RuntimeFiles {
    /// Starts writing them for the run whose collector `collector_id` names.
    pub(crate) fn start(at: PathBuf, collector_id: &str) -> Self {
        let collector_id = collector_id.to_owned();
        Self(Ahead::start(at, move |at| {
            crate::fault::aside(|| Self::write(at, &collector_id))
        }))
    }

    fn write(at: &Path, collector_id: &str) -> Result<(), JavascriptFrontendError> {
        create_directory_all(at)?;
        let mut files = RUNTIME_FILES
            .iter()
            .filter(|(name, _)| *name != PLAYWRIGHT_ADAPTER)
            .map(|(name, text)| {
                let text = match *name {
                    "runtime.mjs" => Cow::Owned(runtime_of(collector_id)),
                    _ => Cow::Borrowed(*text),
                };
                (*name, text)
            })
            .chain([
                (
                    "package.json",
                    Cow::Borrowed("{\"private\":true,\"type\":\"module\"}\n"),
                ),
                (OWN_SCRIPT, Cow::Owned(own_script(collector_id))),
                ("runtime.d.mts", Cow::Owned(runtime_declarations())),
            ]);
        files.try_for_each(|(name, text)| {
            let path = at.join(name);
            count_written(text.len());
            // fault-site: javascript-frontend.runtime-files.write
            fs::write(&path, text.as_bytes()).map_err(|source| io_error(&path, source))
        })
    }

    /// Waits for them and puts them in `workspace`: where they are.
    fn place(mut self, workspace: &Path) -> Result<PathBuf, JavascriptFrontendError> {
        let (made, at) = self.0.made();
        made?;
        let to = workspace.join(RUNTIME_DIRECTORY);
        create_directory_all(to.parent().expect("it is in Supercov's own directory"))?;
        crate::workspace::patiently(|| {
            // fault-site: javascript-frontend.runtime-files.place
            fs::rename(at, &to)
        })
        .map_err(|source| io_error(&to, source))?;
        Ok(to)
    }
}

/// The text of a file of `project`, none for one the copy has no text of. One
/// the run did not capture is what a build made, or is no UTF-8: a source
/// among those ends the run, and any other file is its runner's to read.
fn text_of<'a>(
    project: &CoverageProject,
    texts: &'a Files,
    relative: &Path,
    file: &str,
    measured: bool,
) -> Result<Option<Cow<'a, str>>, JavascriptFrontendError> {
    if !measured && crate::workspace::is_left_out(relative) {
        return Ok(None);
    }
    if let Some(text) = texts.get(file) {
        return Ok(Some(Cow::Borrowed(text)));
    }
    let path = project.root.join(relative);
    // fault-site: javascript-frontend.text-of
    match fs::read_to_string(&path) {
        Ok(text) => Ok(Some(Cow::Owned(text))),
        Err(source) if measured => Err(io_error(&path, source)),
        Err(_) => Ok(None),
    }
}

/// `list` as the items of a JSON list, without its brackets.
fn items(list: &[impl Serialize]) -> Vec<u8> {
    let list = serde_json::to_vec(list).expect("plain data serializes");
    list[1..list.len() - 1].to_vec()
}

/// What was `found` in a file as items of the manifest, by their places in
/// it.
fn in_order<T: Serialize>(found: Vec<T>, place: impl Fn(&T) -> (usize, usize, &String)) -> Vec<u8> {
    let in_order = found
        .into_iter()
        .map(|value| {
            let (line, column, id) = place(&value);
            ((line, column, id.clone()), value)
        })
        .collect::<BTreeMap<_, _>>();
    items(&in_order.into_values().collect::<Vec<_>>())
}

/// `value` as a member of a JSON object, by its `name`.
fn member(name: &str, value: &impl Serialize) -> Vec<u8> {
    let object = serde_json::to_vec(&BTreeMap::from([(name, value)]));
    let object = object.expect("plain data serializes");
    object[1..object.len() - 1].to_vec()
}

/// One part of what was made of each file, as items of one list.
fn joined(files: &[&Made], part: Part) -> Vec<u8> {
    let mut parts = files
        .iter()
        .map(|made| made.part(part))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    // The tables go by their keys; every other list is by file already.
    if part == Part::Probes {
        parts.sort_unstable();
    }
    parts.join(&b","[..])
}

/// What Supercov cannot tell of the project and its sources, each once.
fn limitations_of(project: &CoverageProject, files: &[&Made]) -> Vec<CandidateLimitation> {
    let limitations = project
        .source_limitations
        .iter()
        .map(limitation_from_source)
        .chain(files.iter().flat_map(|made| made.limitations().to_vec()))
        .map(|value| (value.id.clone(), value))
        .collect::<BTreeMap<_, _>>();
    let mut limitations = limitations.into_values().collect::<Vec<_>>();
    limitations.sort_by(|a, b| {
        let place = |value: &CandidateLimitation| (value.line, value.column);
        (&a.file, place(a), &a.id).cmp(&(&b.file, place(b), &b.id))
    });
    limitations
}

/// The run's manifest: all its sources were found to have, and its scope.
/// Put together as text: what each file has in it was serialized once, when
/// the file was made.
fn manifest_of(
    project: &CoverageProject,
    files: &[&Made],
    limitations: &[CandidateLimitation],
) -> Vec<u8> {
    let scope = serde_json::to_vec(&project.source_scope).expect("plain data serializes");
    let probe_tables = joined(files, Part::Probes);
    let mut manifest = [
        &b"{\"decisions\":["[..],
        &joined(files, Part::Decisions),
        b"],\"points\":[",
        &joined(files, Part::Points),
        b"],\"branches\":[",
        &joined(files, Part::Branches),
        b"],\"limitations\":[",
        &items(limitations),
        b"],\"scope\":",
        &scope,
    ]
    .concat();
    if !probe_tables.is_empty() {
        // What each instrumented module's probes number, by the key the
        // module carries in place of its ids.
        manifest.extend([&b",\"probeTables\":{"[..], &probe_tables, b"}"].concat());
    }
    manifest.push(b'}');
    manifest
}

/// All that a run made of a project's files and of its own, to be placed in
/// its copy.
pub(crate) struct MadeFrontend<'a> {
    project: &'a CoverageProject,
    files: Vec<(String, Made)>,
    bun_configurations: Vec<(&'a str, &'a str)>,
    /// See [`JavascriptFrontend::runtime`].
    runtime: Vec<(&'static str, String)>,
    manifest: Vec<u8>,
    mutants: Vec<u8>,
    exclusions: Vec<u8>,
    limitations: Vec<String>,
    key: String,
    /// Whether the run before this one kept less than this one has.
    anew: bool,
}

/// What each Node process of a copy's command imports first.
#[cfg(unix)]
pub(crate) fn preload(workspace: &Path) -> PathBuf {
    workspace.join(RUNTIME_DIRECTORY).join("register.mjs")
}

/// What a run knows of its copy once its frontend is in place.
#[derive(Debug)]
pub(crate) struct PreparedJavascriptFrontend {
    /// The manifest, the mutants and the statements TypeScript erases, as
    /// the run's evidence has them.
    pub(crate) evidence: Vec<EvidenceArchiveEntry>,
    /// The ids of what Supercov cannot tell.
    pub(crate) limitations: Vec<String>,
    pub(crate) preload_path: PathBuf,
    pub(crate) playwright_config_path: PathBuf,
    pub(crate) vitest_config_path: PathBuf,
    pub(crate) assertion_calls: usize,
    /// What the next run can take from this one, where that is not kept yet.
    pub(crate) to_keep: Option<ToKeep>,
}

/// What a run made of a project's files, for the next run.
#[derive(Debug)]
pub(crate) struct ToKeep {
    key: String,
    files: Vec<(String, Made)>,
}

impl ToKeep {
    pub(crate) fn keep(&self, path: &Path) -> io::Result<()> {
        crate::js_kept::keep(path, &self.key, &self.files)
    }
}

/// Where what is made of a project's files is kept for the copy at
/// `workspace`: beside it, and apart for a pass whose files are other ones.
pub(crate) fn kept_path(workspace: &Path) -> PathBuf {
    let kind = match crate::js_instrumenter::probe_options() {
        (_, true) => "-strong",
        (true, false) => "-mutants",
        (false, false) => "",
    };
    crate::workspace::copy_directory_of(workspace)
        .expect("a workspace lies in its copy")
        .join(format!(".supercov-instrumented{kind}"))
}

/// A file of the project that goes in the copy.
struct Placed<'a> {
    file: &'a str,
    made: &'a Made,
    /// What the file is like in the project.
    like: &'a fs::Metadata,
}

/// A file of the copy, to be written.
struct Placing<'a> {
    path: PathBuf,
    contents: Cow<'a, [u8]>,
    /// The file of the project it is, where it is one.
    of: Option<&'a Placed<'a>>,
    /// The time it gets: where there is none, that of the run.
    at: Option<SystemTime>,
}

impl Placing<'_> {
    /// Writes it. For a file of the project, the time it then has.
    ///
    /// Nothing of the copy is forced to disk, deliberately: the next run makes
    /// its own. Preparing a two-file fixture writes some sixty files, and the
    /// syncs were most of the wait: 240-260 ms of a 290-310 ms phase on a
    /// Windows runner, 370 ms of a 400 ms phase on macOS. Nor is a file
    /// written aside and moved into place: nothing reads the copy before it
    /// is whole. Durability that does matter -- evidence, run state -- goes
    /// through `lifecycle::atomic_write`, which still syncs.
    fn write(&self) -> Result<Option<(String, SystemTime)>, JavascriptFrontendError> {
        let failed = |source| io_error(&self.path, source);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(Placed { like, .. }) = self.of {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(like.permissions().mode());
        }
        // fault-site: javascript-frontend.write.open
        let mut file = fs::open_with(&options, &self.path).map_err(failed)?;
        // fault-site: javascript-frontend.write.contents
        fs::write_all(&mut file, &self.contents).map_err(failed)?;
        count_written(self.contents.len());
        // One that takes no other time keeps that of the run.
        let _ = self.at.map(|at| file.set_modified(at));
        let placed = self.of.map(|placed| (placed, file.metadata()));
        let placed = placed.and_then(|(placed, written)| Some(placed).zip(written.ok()));
        Ok(placed.and_then(|(placed, written)| {
            // The process's umask may have taken some of them.
            let permissions = placed.like.permissions();
            let _ =
                (written.permissions() != permissions).then(|| file.set_permissions(permissions));
            let at = written.modified().ok();
            at.map(|at| (placed.file.to_owned(), at))
        }))
    }
}

/// Writes `placings`, and makes the directories Supercov's own are in: the
/// time each file of the project then has.
fn write_all(
    placings: &[Placing],
) -> Result<BTreeMap<String, SystemTime>, JavascriptFrontendError> {
    let directories = placings
        .iter()
        .filter(|placing| placing.of.is_none())
        .filter_map(|placing| placing.path.parent())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    parallel_map_up_to(&directories, directories.len().div_ceil(16), |directory| {
        create_directory_all(directory)
    })
    .into_iter()
    .collect::<Result<(), _>>()?;
    let written = parallel_map_up_to(placings, placings.len().div_ceil(16), Placing::write);
    let written = written.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(written.into_iter().flatten().collect())
}

/// The list of the TypeScript files among `files` that Node's test runner
/// translates once for all its processes (nodeTypes.cjs), where that is worth
/// it: for a few it is not, and too many would all be read before any test.
fn typescript_list<'a>(files: impl Iterator<Item = &'a str>) -> Option<Vec<u8>> {
    let files = files
        .filter(|file| {
            [".ts", ".mts"]
                .iter()
                .filter_map(|extension| file.strip_suffix(extension))
                .any(|name| !name.ends_with(".d"))
        })
        .collect::<BTreeSet<_>>();
    (3..=256)
        .contains(&files.len())
        .then(|| serde_json::to_vec(&files).expect("plain data serializes"))
}

impl MadeFrontend<'_> {
    /// Places all of it, and the rest of the `runtime`, in `copy`, which has
    /// the rest of the project.
    pub(crate) fn place(
        self,
        copy: &TimedCopy,
        runtime: RuntimeFiles,
    ) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
        timed(&SETUP.place_ns, || self.place_in(copy, runtime))
    }

    fn place_in(
        mut self,
        copy: &TimedCopy,
        runtime: RuntimeFiles,
    ) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
        let workspace = &copy.workspace;
        let runtime = runtime.place(workspace)?;
        link_playwright_package(workspace, self.project, &runtime);
        let adapter = runtime.join("bunTest.mjs");
        let bun_configurations = self
            .bun_configurations
            .iter()
            .map(|(file, text)| {
                let config = with_bun_adapter(text, &adapter.to_string_lossy());
                let mut making = Making::of(text);
                making.set(Part::Code, config.expect("it names preloads"));
                ((*file).to_owned(), making.made(Asked::default()))
            })
            .collect::<Vec<_>>();
        let mut placed = Vec::new();
        for (file, made) in self.files.iter().chain(&bun_configurations) {
            match copy.left_out.get(file) {
                Some(like) => placed.push(Placed { file, made, like }),
                // Gone since it was found, or where no copy is made of it: a
                // source cannot be measured then.
                None if made.is_measured() => {
                    let path = self.project.root.join(file);
                    return Err(io_error(&path, io::ErrorKind::NotFound.into()));
                }
                None => {}
            }
        }
        // A copy gets the time it was first written, so a tool that knows a
        // file by its time (ts-jest) finds what it kept for it. Only where
        // that is newer than all that was copied: a build that compares times
        // has to find an instrumented source newer than the output it already
        // has.
        let newest = placed
            .iter()
            .filter(|placed| !placed.made.is_rewritten())
            .filter_map(|placed| placed.like.modified().ok())
            .fold(copy.newest, SystemTime::max);
        let mut placings = placed
            .iter()
            .map(|placed| {
                let (part, at) = if placed.made.is_rewritten() {
                    let written = placed.made.written();
                    (Part::Code, written.filter(|at| *at > newest))
                } else {
                    (Part::Authored, placed.like.modified().ok())
                };
                Placing {
                    path: workspace.join(placed.file),
                    contents: placed.made.part(part).into(),
                    of: Some(placed),
                    at,
                }
            })
            .collect::<Vec<_>>();
        let rewritten = placed
            .iter()
            .filter(|placed| placed.made.is_rewritten())
            .map(|placed| (placed.file.to_owned(), placed.made))
            .collect::<BTreeMap<_, _>>();
        let names = rewritten.keys().cloned().collect::<Vec<_>>();
        let list = serde_json::to_vec(&names).expect("plain data serializes");
        let sizes = rewritten.values().flat_map(|made| made.sizes());
        let sizes = serde_json::to_vec(&sizes.collect::<Vec<_>>()).expect("plain data serializes");
        let typescript = typescript_list(placed.iter().map(|placed| placed.file));
        let (_, strong) = crate::js_instrumenter::probe_options();
        let mut own: Vec<(String, Cow<[u8]>)> = vec![
            (AUTHORED_LIST.into(), list.into()),
            (AUTHORED_SIZES.into(), sizes.into()),
            (
                PLAYWRIGHT_CONFIG.into(),
                playwright_config(self.project).into_bytes().into(),
            ),
            (
                VITEST_CONFIG.into(),
                vitest_config(workspace, self.project).into_bytes().into(),
            ),
            (
                ".supercov/vitestCommands.mjs".into(),
                VITEST_COMMANDS.as_bytes().into(),
            ),
        ];
        own.extend(typescript.map(|list| (TYPESCRIPT_LIST.into(), list.into())));
        // A strong pass's runs read the mutants they take turns with.
        own.extend(strong.then(|| {
            let path = ".supercov/frontend-evidence/mutants.json";
            (path.into(), self.mutants.as_slice().into())
        }));
        own.extend(self.runtime.iter().map(|(name, text)| {
            let path = format!("{RUNTIME_DIRECTORY}/{name}");
            (path, text.as_bytes().into())
        }));
        for (file, made) in &rewritten {
            let authored = made.part(Part::Authored);
            own.push((format!("{AUTHORED_DIRECTORY}/{file}"), authored.into()));
            // Only an instrumented source has one.
            let layout = made.part(Part::Layout);
            own.extend((!layout.is_empty()).then(|| {
                let path = format!("{LAYOUT_DIRECTORY}/{file}.json");
                (path, layout.into())
            }));
        }
        placings.extend(own.into_iter().map(|(path, contents)| Placing {
            path: workspace.join(path),
            contents,
            of: None,
            at: None,
        }));
        let assertion_calls = placed.iter().map(|placed| placed.made.assertions()).sum();
        let (_, written) = crate::threads::both(
            || crate::workspace::hide_rewritten_files(workspace, &names),
            || write_all(&placings),
        );
        let written = written?;
        let mut anew = self.anew;
        for (file, made) in &mut self.files {
            let at = written.get(file).copied();
            anew |= made.written() != at;
            made.set_written(at);
        }
        Ok(PreparedJavascriptFrontend {
            evidence: [
                ("manifest.json", self.manifest),
                ("mutants.json", self.mutants),
                ("statement-exclusions.json", self.exclusions),
            ]
            .map(|(path, contents)| EvidenceArchiveEntry {
                path: path.into(),
                contents,
            })
            .into(),
            limitations: self.limitations,
            preload_path: runtime.join("register.mjs"),
            playwright_config_path: workspace.join(PLAYWRIGHT_CONFIG),
            vitest_config_path: workspace.join(VITEST_CONFIG),
            assertion_calls,
            to_keep: anew.then_some(ToKeep {
                key: self.key,
                files: self.files,
            }),
        })
    }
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
    "export declare function strongSlot(file: string, made: object): { a: number; h(): void };\n",
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        coverage_report::ProbeTableIds,
        js_instrumenter::{CandidateBranch, CandidateDecision, CandidatePoint},
        project_discovery::discover_coverage_project,
        source_discovery::{SourceScope, SourceScopeEntry, SourceScopeStatus},
    };
    use serde::Deserialize;
    use std::time::{Duration, UNIX_EPOCH};

    /// The manifest as its readers have it: the frontend puts the same text
    /// together itself.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct JavascriptManifest {
        decisions: Vec<CandidateDecision>,
        points: Vec<CandidatePoint>,
        branches: Vec<CandidateBranch>,
        limitations: Vec<CandidateLimitation>,
        scope: SourceScope,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        probe_tables: BTreeMap<String, ProbeTableIds>,
    }

    impl PreparedJavascriptFrontend {
        fn evidence(&self, name: &str) -> &[u8] {
            let entry = self.evidence.iter().find(|entry| entry.path == name);
            &entry.unwrap().contents
        }

        fn manifest(&self) -> JavascriptManifest {
            serde_json::from_slice(self.evidence("manifest.json")).unwrap()
        }
    }

    fn unique() -> String {
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        format!(
            "{}-{}-{}",
            std::process::id(),
            nanos.as_nanos(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// What a run does with a project for its copy: `workspace` has the
    /// files of the project, and those the frontend places itself are left
    /// out of it.
    fn prepare_from(
        workspace: &Path,
        project: &CoverageProject,
        kept: Option<Kept>,
    ) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
        let _ = std::fs::remove_dir_all(workspace.join(".supercov"));
        let files = crate::integrity::ProjectFiles::of(&project.root).unwrap();
        let inputs =
            crate::integrity::JavascriptInputs::read(&project.root, project, files).unwrap();
        let frontend = JavascriptFrontend::of(project, &inputs.captured.files, "collector")?;
        let mut left_out = BTreeMap::new();
        for file in frontend.placed() {
            let path = workspace.join(&file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&path);
            let like = std::fs::symlink_metadata(project.root.join(&file)).ok();
            left_out.extend(like.map(|like| (file, like)));
        }
        let copy = TimedCopy {
            workspace: workspace.to_owned(),
            newest: UNIX_EPOCH,
            left_out,
            beside: Vec::new(),
        };
        frontend.make(kept)?.place(&copy, runtime_beside(workspace))
    }

    /// The runtime a run writes from its start.
    fn runtime_beside(workspace: &Path) -> RuntimeFiles {
        RuntimeFiles::start(workspace.with_extension("runtime"), "collector")
    }

    fn prepare_javascript_frontend(
        workspace: &Path,
        project: &CoverageProject,
    ) -> Result<PreparedJavascriptFrontend, JavascriptFrontendError> {
        prepare_from(workspace, project, None)
    }

    /// The project at `root`, as `node --test` measures it.
    fn project_at(root: &Path) -> CoverageProject {
        let command = ["node".into(), "--test".into()];
        discover_coverage_project(root, &BTreeMap::new(), &command).unwrap()
    }

    /// Every file below `directory`, by its path there, and its contents.
    fn files_below(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut directories = vec![directory.to_owned()];
        while let Some(current) = directories.pop() {
            for entry in std::fs::read_dir(current).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    directories.push(path);
                } else {
                    let local = path.strip_prefix(directory).unwrap().to_owned();
                    files.insert(local, std::fs::read(path).unwrap());
                }
            }
        }
        files
    }

    fn modified(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn set_modified(path: &Path, at: SystemTime) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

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

    /// Making the frontend and placing it refuse each step that fails, and
    /// say where: a source that is not the project's, a directory made, a
    /// file made or written, and Supercov breaking its own invariant on a
    /// source or a test file.
    #[test]
    fn making_and_placing_the_frontend_refuse_each_step_that_fails() {
        for (fault, says) in [
            (
                "javascript-source-path#javascript-frontend.of",
                "unsafe source path: src/example.mjs",
            ),
            ("instrument-source", "failed to instrument src/example.mjs:"),
            (
                "instrument-test",
                "failed to instrument test/example.test.mjs:",
            ),
            ("fs.create_dir_all@1", "/.supercov:"),
            (
                "fs.rename#javascript-frontend.runtime-files.place",
                "/.supercov/node_modules:",
            ),
            (
                "fs.create_dir_all@4",
                "/.supercov/node_modules/.authored/src:",
            ),
            // The files of the project come before Supercov's own.
            (
                "fs.open_with#javascript-frontend.write.open",
                "/src/example.mjs:",
            ),
            (
                "fs.write_all#javascript-frontend.write.contents",
                "/src/example.mjs:",
            ),
            (
                "fs.open_with#javascript-frontend.write.open@2",
                "/test/example.test.mjs:",
            ),
            (
                "fs.write_all#javascript-frontend.write.contents@3",
                "/.supercov/node_modules/authored-sources.json:",
            ),
        ] {
            let (source_root, workspace, project) = frontend_fixture();
            let prepared =
                crate::fault::during(fault, || prepare_javascript_frontend(&workspace, &project));
            let error = prepared.expect_err(fault).to_string().replace('\\', "/");
            assert!(error.contains(says), "{fault}: {error}");
            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(workspace);
        }
        let (source_root, workspace, project) = frontend_fixture();
        prepare_javascript_frontend(&workspace, &project).unwrap();
        // The runtime's own files, which are written ahead of the rest.
        for (fault, says) in [
            ("fs.create_dir_all", "/ahead:"),
            (
                "fs.write#javascript-frontend.runtime-files.write",
                "/ahead/",
            ),
        ] {
            let ahead = workspace.join("ahead");
            let written = crate::fault::during(fault, || RuntimeFiles::write(&ahead, "collector"));
            let error = written.expect_err(fault).to_string().replace('\\', "/");
            assert!(error.contains(says), "{fault}: {error}");
        }
        // One that is not there ends the run as it is placed.
        fs::write(workspace.join("file"), "").unwrap();
        let ahead = RuntimeFiles::start(workspace.join("file/ahead"), "collector");
        let error = ahead.place(&workspace).unwrap_err().to_string();
        assert!(error.replace('\\', "/").contains("/file/ahead"), "{error}");
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// A file the run did not capture is read from the project: what a build
    /// wrote is, unless it is gone by then, and a file that is not UTF-8 has
    /// no text to read. A source without a text ends the run, and so does one
    /// the project no longer has once it is copied; any other file is left to
    /// its runner as it is. A file the copy leaves out is not in it.
    #[test]
    fn a_file_without_a_text_ends_the_run_only_where_it_is_measured() {
        let (source_root, workspace, mut project) = frontend_fixture();
        let entry = |file: &str, reason: &str| SourceScopeEntry {
            file: file.into(),
            status: SourceScopeStatus::Excluded,
            reason: reason.into(),
            package_root: None,
        };
        let built = "import assert from 'node:assert';\nassert(true);\n";
        let latin = b"// caf\xe9\n";
        for (file, contents) in [
            ("public/app-1a2b3c4d.js", built.as_bytes()),
            ("test/latin.test.mjs", latin),
        ] {
            for root in [&source_root, &workspace] {
                std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
                std::fs::write(root.join(file), contents).unwrap();
            }
        }
        std::fs::create_dir(source_root.join("target")).unwrap();
        std::fs::write(source_root.join("target/old.test.mjs"), built).unwrap();
        let entries = &mut project.source_scope.entries;
        entries.push(entry(
            "public/app-1a2b3c4d.js",
            crate::source_discovery::BUILT_ASSET_REASON,
        ));
        entries.push(entry("test/latin.test.mjs", "test or fixture source"));
        entries.push(entry("target/old.test.mjs", "test or fixture source"));
        entries.push(entry(
            "public/app-5e6f7a8b.js",
            crate::source_discovery::BUILT_ASSET_REASON,
        ));
        let prepared = prepare_javascript_frontend(&workspace, &project).unwrap();
        // The test's own assertion, and that of what was built.
        assert_eq!(prepared.assertion_calls, 2);
        assert_eq!(
            rewritten_files(&workspace),
            [
                "public/app-1a2b3c4d.js",
                "src/example.mjs",
                "test/example.test.mjs",
            ]
        );
        // A process reads the code of each without the map after it.
        let sizes = fs::read(workspace.join(AUTHORED_SIZES)).unwrap();
        let sizes: Vec<usize> = serde_json::from_slice(&sizes).unwrap();
        let written = rewritten_files(&workspace).into_iter().flat_map(|file| {
            let copy = fs::read_to_string(workspace.join(file)).unwrap();
            [copy.find(INLINE_MAP).unwrap(), copy.len()]
        });
        assert_eq!(sizes, written.collect::<Vec<_>>());
        assert_eq!(
            fs::read(workspace.join("test/latin.test.mjs")).unwrap(),
            latin
        );
        assert!(!workspace.join("public/app-5e6f7a8b.js").exists());
        assert!(!workspace.join("target").exists());
        std::fs::write(source_root.join("src/example.mjs"), latin).unwrap();
        let error = prepare_javascript_frontend(&workspace, &project).unwrap_err();
        assert!(
            error.to_string().contains("example.mjs: stream did not"),
            "{error}"
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);

        let (source_root, workspace, project) = frontend_fixture();
        let texts = project
            .source_scope
            .entries
            .iter()
            .map(|entry| (entry.file.clone(), String::new()))
            .collect();
        let placed = |left_out: &[&str]| {
            let _ = std::fs::remove_dir_all(workspace.join(".supercov"));
            let frontend = JavascriptFrontend::of(&project, &texts, "collector").unwrap();
            let left_out = left_out.iter().map(|file| {
                std::fs::remove_file(workspace.join(file)).unwrap();
                let like = std::fs::symlink_metadata(source_root.join(file)).unwrap();
                ((*file).to_owned(), like)
            });
            let copy = TimedCopy {
                workspace: workspace.clone(),
                newest: UNIX_EPOCH,
                left_out: left_out.collect(),
                beside: Vec::new(),
            };
            let made = frontend.make(None).unwrap();
            made.place(&copy, runtime_beside(&workspace))
        };
        let error = placed(&[]).unwrap_err().to_string().replace('\\', "/");
        assert!(
            error.contains("/src/example.mjs: entity not found"),
            "{error}"
        );
        placed(&["src/example.mjs"]).unwrap();
        assert!(workspace.join("src/example.mjs").is_file());
        let test = |root: &Path| std::fs::read(root.join("test/example.test.mjs")).unwrap();
        assert_eq!(test(&workspace), test(&source_root));
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// The next run makes nothing of what is as it was, and places the same:
    /// each file, the manifest and what else its evidence has. Where one file
    /// is another, that alone is made again. A copy keeps the time it was
    /// first written, unless something copied is as new.
    #[test]
    fn the_next_run_makes_only_what_is_not_as_it_was() {
        let (source_root, workspace, _) = frontend_fixture();
        for root in [&source_root, &workspace] {
            fs::write(
                root.join("src/other.ts"),
                "export const one = (a?: 1) => a ?? 1;\n",
            )
            .unwrap();
            fs::write(root.join("src/broken.mjs"), "export const = 1;\n").unwrap();
            fs::write(root.join("bunfig.toml"), "preload = \"./first.ts\"\n").unwrap();
        }
        let project = project_at(&source_root);
        let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        for file in files_below(&source_root).keys() {
            set_modified(&source_root.join(file), old);
        }
        let kept = source_root.join("kept");
        let run = |fault: &str| {
            let kept_before = Kept::read(&kept);
            let prepared =
                crate::fault::during(fault, || prepare_from(&workspace, &project, kept_before))
                    .unwrap();
            let kept_anew = prepared
                .to_keep
                .as_ref()
                .map(|to_keep| to_keep.keep(&kept).unwrap())
                .is_some();
            (files_below(&workspace), prepared, kept_anew)
        };
        let nothing_is_made = "instrument-source,instrument-test";
        let (first, prepared, kept_anew) = run("");
        assert!(kept_anew);
        let rewritten = [
            "bunfig.toml",
            "src/example.mjs",
            "src/other.ts",
            "test/example.test.mjs",
        ];
        assert_eq!(rewritten_files(&workspace), rewritten);
        let times = || rewritten.map(|file| modified(&workspace.join(file)));
        let written = times();
        assert_eq!(modified(&workspace.join("src/broken.mjs")), old);
        let (second, again, kept_anew) = run(nothing_is_made);
        assert_eq!(second, first);
        assert!(!kept_anew);
        assert_eq!(times()[1..], written[1..]);
        for (one, other) in prepared.evidence.iter().zip(&again.evidence) {
            assert_eq!(one, other);
        }
        assert_eq!(again.evidence.len(), 3);
        assert_eq!(again.limitations, prepared.limitations);
        assert_eq!(
            again.limitations,
            ["javascript-file-not-parsed#src/broken.mjs"]
        );
        assert_eq!(again.assertion_calls, prepared.assertion_calls);

        // Another text of one source.
        let edited = "export function value(a, b) { return a && b ? 1 : 0; }\n";
        fs::write(source_root.join("src/example.mjs"), edited).unwrap();
        let (third, prepared, kept_anew) = run("instrument-test");
        assert!(kept_anew);
        let changed = third
            .iter()
            .filter(|(file, contents)| first.get(*file) != Some(*contents))
            .map(|(file, _)| file.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>();
        assert_eq!(
            changed,
            [
                ".supercov/node_modules/.authored/src/example.mjs",
                ".supercov/node_modules/.layout/src/example.mjs.json",
                ".supercov/node_modules/authored-sizes.json",
                "src/example.mjs",
            ]
        );
        assert_eq!(times()[2..], written[2..]);
        assert!(prepared.manifest().decisions[0].source.contains("&&"));

        // As new as a file that was copied, all but that one are written anew.
        let new = SystemTime::now() + Duration::from_secs(3600);
        set_modified(&source_root.join("src/broken.mjs"), new);
        let (fourth, _, kept_anew) = run(nothing_is_made);
        assert_eq!(fourth, third);
        assert!(kept_anew);
        assert_eq!(modified(&workspace.join("src/broken.mjs")), new);
        assert!(times()[2..].iter().all(|at| *at != written[2] && *at < new));
        // What another build kept, or for another run, is of no use.
        let to_keep = ToKeep {
            key: "another".into(),
            files: Vec::new(),
        };
        to_keep.keep(&kept).unwrap();
        let (fifth, _, kept_anew) = run("");
        assert_eq!(fifth, third);
        assert!(kept_anew);
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// A copy has the permissions its file has in the project, whatever the
    /// process takes from new files: a script a test starts by its name has
    /// to stay one that can be.
    #[cfg(unix)]
    #[test]
    fn a_copy_has_the_permissions_of_its_file() {
        use std::os::unix::fs::PermissionsExt;
        let (source_root, workspace, _) = frontend_fixture();
        let modes = [
            ("src/example.mjs", 0o777),
            ("src/plain.mjs", 0o640),
            ("test/example.test.mjs", 0o444),
            ("test/written.test.mjs", 0o775),
        ];
        for (file, mode) in modes {
            let path = source_root.join(file);
            if !path.exists() {
                fs::write(&path, "export const a = () => 1;\n").unwrap();
            }
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
        let project = project_at(&source_root);
        prepare_javascript_frontend(&workspace, &project).unwrap();
        for (file, mode) in modes {
            let copied = fs::metadata(workspace.join(file)).unwrap().permissions();
            assert_eq!(copied.mode() & 0o7777, mode, "{file}");
        }
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// Node's test runner is given the list of the TypeScript files it can
    /// translate once, where there are more than two and not too many.
    #[test]
    fn typescript_files_are_listed_for_the_test_runner() {
        let list = |files: &[&str]| {
            typescript_list(files.iter().copied())
                .map(|list| serde_json::from_slice::<Vec<String>>(&list).unwrap())
        };
        assert_eq!(
            list(&[
                "c.mts", "a.ts", "x.d.ts", "b.ts", "y.d.mts", "z.tsx", "w.cts", "v.js"
            ]),
            Some(vec!["a.ts".into(), "b.ts".into(), "c.mts".into()])
        );
        assert_eq!(list(&["a.ts", "b.ts", "x.d.ts"]), None);
        let many = |count: usize| {
            let files = (0..count).map(|n| format!("{n}.ts")).collect::<Vec<_>>();
            list(&files.iter().map(String::as_str).collect::<Vec<_>>())
        };
        assert_eq!(many(256).unwrap().len(), 256);
        assert_eq!(many(257), None);

        let (source_root, workspace, _) = frontend_fixture();
        for file in ["src/a.ts", "src/b.mts", "test/c.test.ts"] {
            fs::write(source_root.join(file), "export const a: number = 1;\n").unwrap();
        }
        prepare_javascript_frontend(&workspace, &project_at(&source_root)).unwrap();
        assert_eq!(
            fs::read_to_string(workspace.join(TYPESCRIPT_LIST)).unwrap(),
            r#"["src/a.ts","src/b.mts","test/c.test.ts"]"#
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    /// What a run made is kept beside its copy, apart for a pass that writes
    /// other code.
    #[test]
    fn each_kind_of_pass_keeps_its_own() {
        use crate::js_instrumenter::{MUTANTS_FOR_TEST, STRONG_FOR_TEST};
        let copy = Path::new("/p/.supercov/workspaces/workspace");
        let kept = |mutants, strong| {
            MUTANTS_FOR_TEST.with(|flag| flag.set(Some(mutants)));
            STRONG_FOR_TEST.with(|flag| flag.set(Some(strong)));
            let path = kept_path(&copy.join("tree/app"));
            MUTANTS_FOR_TEST.with(|flag| flag.set(None));
            STRONG_FOR_TEST.with(|flag| flag.set(None));
            path
        };
        assert_eq!(kept(false, false), copy.join(".supercov-instrumented"));
        assert_eq!(
            kept(true, false),
            copy.join(".supercov-instrumented-mutants")
        );
        assert_eq!(kept(true, true), copy.join(".supercov-instrumented-strong"));
    }

    /// The copy's `bunfig.toml` loads the Bun adapter before the preloads it
    /// names -- at the top and under `[test]`, one path or a list, in any
    /// directory -- and the project's follow in their order. The text as
    /// written is kept as the authored copy. A config naming no preload, an
    /// empty list, a preload that is no path, or text that is no TOML is left
    /// as it is.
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
            for root in [&source_root, &workspace] {
                for (file, text) in configs {
                    let path = root.join(file);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, text).unwrap();
                }
            }
            // The copy has none where a build writes.
            fs::create_dir_all(source_root.join("target")).unwrap();
            fs::write(source_root.join("target/bunfig.toml"), configs[0].1).unwrap();
            (source_root, workspace, project)
        };
        let (source_root, workspace, project) = fixture();
        prepare_javascript_frontend(&workspace, &project).unwrap();
        assert!(!workspace.join("target").exists());
        let adapter = workspace.join(RUNTIME_DIRECTORY).join("bunTest.mjs");
        let adapter = adapter.to_string_lossy().into_owned();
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
        // One that cannot be written stops the run: the source and the test
        // come before it.
        let (source_root, workspace, project) = fixture();
        let fault = "fs.open_with#javascript-frontend.write.open@3";
        let prepared =
            crate::fault::during(fault, || prepare_javascript_frontend(&workspace, &project));
        let error = prepared.unwrap_err().to_string();
        assert!(error.contains("bunfig.toml: "), "{error}");
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        let prepared = prepare_javascript_frontend(&workspace, &project).unwrap();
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
            prepare_javascript_frontend(&workspace, &project)
        })
        .unwrap();
        assert!(
            prepared
                .limitations
                .contains(&"javascript-file-not-parsed#src/check.mjs".to_owned()),
            "{:?}",
            prepared.manifest().limitations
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

    /// A helper's declaration is found by its value, typed as a TypeScript
    /// file's is or not, spaced as printed or as inserted.
    #[test]
    fn a_helper_declaration_is_found_with_or_without_its_type() {
        const VALUE: &str = "globalThis.__SUPERCOV_DIRECT_RUNTIME__.mcdcBegin";
        for (code, at) in [
            (format!("var x = 1;\nvar h_1 = {VALUE}, c_1 = 2;"), Some(15)),
            // As the copy of the author's text inserts it.
            (format!("var h_1={VALUE},c_1=2;const a = 1;"), Some(4)),
            (
                format!("var h_1:typeof import(\"./r.mjs\").mcdcBegin={VALUE};"),
                Some(4),
            ),
            (
                format!("var h_1: typeof import(\"./r.mjs\").mcdcBegin = {VALUE}, c_1 = 2;"),
                Some(4),
            ),
            // A use of the name elsewhere is not its declaration.
            (format!("h_1(); var h_1 = {VALUE};"), Some(11)),
            (format!("oh_1 = 1;\nconst h_1 = {VALUE};\n"), Some(16)),
            // Another value, typed or not, or no such name.
            (
                "var h_1: typeof import(\"./r.mjs\").mcdcBegin = other.mcdcBegin;".into(),
                None,
            ),
            ("var h_1 = other.mcdcBegin;".into(), None),
            ("var x = 1;".into(), None),
        ] {
            assert_eq!(helper_declaration(&code, "h_1"), at, "{code}");
        }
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
        let adapter = VITEST_COMMANDS;
        // Evidence leaves the browser over Vitest's own command channel. The
        // dev-server endpoint this replaced was reachable by anything loaded in
        // that realm and took the test file's identity on the browser's word.
        assert!(adapter.contains("export function supercovBrowserCommands()"));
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
        let config = vitest_config(&workspace, &project);
        assert!(config.contains("config?.test?.browser?.enabled"));
        assert!(config.contains("supercovFile('node_modules/vitestBrowser.mjs')"));
        assert!(config.contains("supercovFile(`node_modules/${supercovNodeSetup}`)"));
        // The command exists only for the mode that uses it.
        assert!(config.contains("browser: { commands: supercovBrowserCommands() }"));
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
            prepare_javascript_frontend(&workspace, &project).unwrap();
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
            prepare_javascript_frontend(&workspace, &project).unwrap();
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        let (source_root, workspace, _) = frontend_fixture();
        fs::write(
            source_root.join("src/typed.ts"),
            "export function value(a: boolean, b: boolean): number {\n  if (a || b) return 1;\n  return 0;\n}\n",
        )
        .unwrap();
        let project = project_at(&source_root);
        assert!(project.playwright_config.is_none());
        prepare_javascript_frontend(&workspace, &project).unwrap();
        let transformed = fs::read_to_string(workspace.join("src/typed.ts")).unwrap();
        assert!(transformed.contains(crate::js_instrumenter::RUNTIME_LOADER_START));
        fs::remove_dir_all(source_root).unwrap();
        fs::remove_dir_all(workspace).unwrap();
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
    fn no_runtime_file_names_a_map_that_is_not_shipped() {
        for (name, text) in RUNTIME_FILES {
            let last = text.lines().next_back().unwrap_or_default();
            assert!(!last.starts_with("//# sourceMappingURL="), "{name}: {last}");
        }
    }

    #[test]
    fn prepares_sorted_complete_manifest_without_touching_source_project() {
        let (source_root, workspace, _) = frontend_fixture();
        let more = [
            (
                "src/a.ts",
                "import { value } from './example.mjs';\nimport type { B } from './b';\nexport const a = (b: B) => value(b, 1) ?? 2;\n",
            ),
            (
                "src/b.ts",
                "export type B = number;\nexport const b = (x: B) => { if (x && x > 1) { return 1; } return x < 0 && x > -9 ? 2 : 3; };\nexport const c = (x?: B) => (x ?? 1) + (x ? 1 : 2);\n",
            ),
            ("src/broken.mjs", "export const = 1;\n"),
            ("src/worse.mjs", "export const = 2;\n"),
        ];
        for (file, text) in more {
            fs::write(source_root.join(file), text).unwrap();
        }
        let mut project = project_at(&source_root);
        project.source_limitations.push(SourceLimitation {
            id: "a-limitation".into(),
            kind: "source-scope".into(),
            file: "src/c.mjs".into(),
            line: 3,
            column: 1,
            source: String::new(),
            reason: "it is a test's".into(),
        });
        let before = files_below(&source_root);
        let prepared = prepare_javascript_frontend(&workspace, &project).unwrap();
        assert_eq!(files_below(&source_root), before);
        let transformed = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        assert!(transformed.contains("__SUPERCOV_DIRECT_RUNTIME__"));
        for path in [
            &prepared.preload_path,
            &prepared.playwright_config_path,
            &prepared.vitest_config_path,
        ] {
            assert!(path.is_file(), "{}", path.display());
        }
        assert_eq!(prepared.assertion_calls, 1);
        // No pass but a strong one reads the mutants in the copy.
        assert!(!workspace.join(".supercov/frontend-evidence").exists());

        // Every item of the manifest by its place, as its readers have it.
        let manifest = prepared.manifest();
        assert_eq!(
            serde_json::to_string(&manifest).unwrap(),
            String::from_utf8_lossy(prepared.evidence("manifest.json"))
        );
        assert_eq!(manifest.scope, project.source_scope);
        assert_eq!(manifest.probe_tables.len(), 3);
        let is_sorted = |places: Vec<(&String, usize, usize, &String)>| {
            assert!(places.len() > 1 && places.is_sorted(), "{places:?}");
        };
        is_sorted(
            (manifest.decisions.iter())
                .map(|value| (&value.file, value.line, value.column, &value.id))
                .collect(),
        );
        is_sorted(
            (manifest.points.iter())
                .map(|value| (&value.file, value.line, value.column, &value.id))
                .collect(),
        );
        is_sorted(
            (manifest.branches.iter())
                .map(|value| (&value.file, value.line, value.column, &value.id))
                .collect(),
        );
        is_sorted(
            (manifest.limitations.iter())
                .map(|value| (&value.file, value.line, value.column, &value.id))
                .collect(),
        );
        let limited = [
            "javascript-file-not-parsed#src/broken.mjs",
            "a-limitation",
            "javascript-file-not-parsed#src/worse.mjs",
        ];
        assert!(
            limited
                .iter()
                .all(|id| prepared.limitations.contains(&(*id).to_owned())),
            "{:?}",
            prepared.limitations
        );
        // The import only a type uses is no statement that runs.
        let erased: Vec<CandidatePoint> =
            serde_json::from_slice(prepared.evidence("statement-exclusions.json")).unwrap();
        assert!(erased.iter().all(|point| point.file == "src/a.ts"));
        // A project whose scope lists nothing -- servers measured, no
        // JavaScript of its own -- prepares with nothing to arm.
        let bare = CoverageProject {
            source_files: Vec::new(),
            source_limitations: Vec::new(),
            source_scope: SourceScope {
                entries: Vec::new(),
                ..project.source_scope.clone()
            },
            ..project.clone()
        };
        let empty = prepare_javascript_frontend(&workspace, &bare).unwrap();
        assert_eq!(
            empty.manifest(),
            JavascriptManifest {
                decisions: Vec::new(),
                points: Vec::new(),
                branches: Vec::new(),
                limitations: Vec::new(),
                scope: bare.source_scope.clone(),
                probe_tables: BTreeMap::new(),
            }
        );
        assert_eq!(empty.evidence("statement-exclusions.json"), b"[]");
        assert_eq!(rewritten_files(&workspace), [""; 0]);
        fs::remove_dir_all(source_root).unwrap();
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A source a strong pass gives no switch runs as written, but for the
    /// assertions it makes: those are tracked as a test file's are. Its runs
    /// read the mutants they take turns with in the copy.
    #[test]
    fn a_strong_pass_keeps_a_source_it_gives_no_switch_as_written() {
        use crate::js_instrumenter::{STRONG_FILES_FOR_TEST, STRONG_FOR_TEST};
        let (source_root, workspace, _) = frontend_fixture();
        let asserts =
            "import assert from 'node:assert';\nexport const check = (value) => assert(value);\n";
        fs::write(source_root.join("src/check.mjs"), asserts).unwrap();
        let project = project_at(&source_root);
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = Some(Default::default()));
        let prepared = prepare_javascript_frontend(&workspace, &project);
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = None);
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        let prepared = prepared.unwrap();
        // The test's own assertion, and the source's.
        assert_eq!(prepared.assertion_calls, 2);
        let read = |path: PathBuf| fs::read_to_string(path).unwrap();
        assert_eq!(
            read(workspace.join("src/example.mjs")),
            read(source_root.join("src/example.mjs"))
        );
        assert_eq!(
            rewritten_files(&workspace),
            ["src/check.mjs", "test/example.test.mjs"]
        );
        let tracked = read(workspace.join("src/check.mjs"));
        assert!(
            tracked.contains("(\"node:assert.ok\", \"src/check.mjs:2:33\""),
            "{tracked}"
        );
        assert_eq!(
            read(authored_path(&workspace, Path::new("src/check.mjs"))),
            asserts
        );
        assert_eq!(
            read(workspace.join(".supercov/frontend-evidence/mutants.json")).as_bytes(),
            prepared.evidence("mutants.json")
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_description_names_a_link_and_an_error() {
        let root = temporary("ancestors-link");
        std::os::unix::fs::symlink(&root, root.join("link")).unwrap();
        let described = describe_ancestors(&root.join("link/child"));
        assert!(described.contains("link=link"), "{described}");
        // A name longer than any file system takes.
        let described = describe_ancestors(&root.join("n".repeat(300)));
        assert!(described.contains(" -> "), "{described}");
        fs::remove_dir_all(root).unwrap();
    }

    /// A path that leaves the project is refused, and one the test fault
    /// says does.
    #[test]
    fn a_source_path_that_leaves_the_project_is_refused() {
        for file in [
            "/etc/passwd",
            "../outside.js",
            "src/../../outside.js",
            "./a.js",
        ] {
            assert!(
                matches!(
                    project_relative(file),
                    Err(JavascriptFrontendError::UnsafeSourcePath(refused)) if refused == file
                ),
                "{file}"
            );
        }
        assert_eq!(project_relative("src/a.js").unwrap(), Path::new("src/a.js"));
        assert!(
            crate::fault::during("javascript-source-path", || project_relative("src/a.js"))
                .is_err()
        );
        assert_eq!(
            runtime_specifier(Path::new("src/a.js"), "runtime.mjs"),
            "../.supercov/node_modules/runtime.mjs"
        );
    }

    #[test]
    fn a_file_is_kept_as_its_author_wrote_it() {
        // A source is also in the source scope, where the assertions of a
        // file that runs as written are tracked.
        let (source_root, workspace, project) = frontend_fixture();
        let written = fs::read_to_string(workspace.join("src/example.mjs")).unwrap();
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
    fn a_runtime_that_does_not_parse_is_carried_as_written() {
        // One the parser gives up on, and one it reads with an error.
        for body in ["const a = {;", "const a;"] {
            let source = format!("{body}\nexport {{ a }};\n");
            assert_eq!(compact_runtime(&source), source);
        }
        assert_eq!(compact_runtime("const a = 1;\n"), "const a = 1;\n");
    }

    #[test]
    fn a_map_shorter_than_the_code_is_left_as_it_is() {
        let source = "export function f(a: boolean, b: boolean) {\n  return a && b;\n}\n";
        let mut output =
            instrument_with_import_policy(source, "src/a.ts", "./capability.mjs", false).unwrap();
        assert!(output.runtime.is_some());
        // No runtime to load, or no helper to load it before: nothing goes in.
        let mut unprobed = output.clone();
        unprobed.runtime = None;
        install_before_helpers(&mut unprobed, "load();\n");
        assert_eq!(unprobed.code, output.code);
        let mut helperless = output.clone();
        let begin = helperless.runtime.as_ref().unwrap().mcdc_begin.clone();
        helperless.code = helperless.code.replace(&begin, "renamed");
        let before = helperless.code.clone();
        install_before_helpers(&mut helperless, "load();\n");
        assert_eq!(helperless.code, before);
        // Past the last line the map has, the map has nothing to move.
        output.map.as_mut().unwrap()["mappings"] = serde_json::Value::from("");
        output.code = format!("\n\n\n{}", output.code);
        install_before_helpers(&mut output, "load();\n");
        assert_eq!(output.map.as_ref().unwrap()["mappings"], "");
        assert!(
            output.code.starts_with("\n\n\nload();\n"),
            "{}",
            output.code
        );
    }

    /// What installs the runtime: a loader, only where Node runs the file, a
    /// guarded copy, or an import of the one a page shares.
    #[test]
    fn what_installs_the_runtime_is_guarded_where_a_browser_runs_it() {
        let file = Path::new("src/a.js");
        let loader = bootstrap_loader(file, false);
        assert!(
            loader.starts_with(crate::js_instrumenter::RUNTIME_LOADER_START),
            "{loader}"
        );
        assert!(loader.contains("../.supercov/node_modules/bootstrap.cjs"));
        assert_eq!(
            bootstrap_loader(file, true),
            format!("if (globalThis.process?.versions?.node) {loader}")
        );
        let runtime = "const runtime = 1;\nexport { runtime };\n";
        let copy = bootstrap_runtime(runtime, None);
        assert!(copy.contains("{\nconst runtime = 1;\n}"), "{copy}");
        assert!(!copy.contains("export"), "{copy}");
        assert_eq!(
            bootstrap_runtime(runtime, Some("../x.mjs")),
            "import \"../x.mjs\";\n"
        );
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
        for (name, text) in RUNTIME_FILES {
            assert!(!text.is_empty(), "embedded runtime is empty: {name}");
        }
        assert!(runtime_of("collector-1").contains("runtimeInstanceToken = \"collector-1\""));
    }

    /// The script is one text for every run, whose first line says which
    /// build's it is and names the run's collector. It holds each file a
    /// process may load of Supercov that is no program or preload.
    #[test]
    fn the_files_processes_load_are_one_script() {
        let script = own_script("collector-1");
        let (head, body) = script.split_once("*/ ").unwrap();
        assert_eq!(
            head,
            format!("/*{} collector-1", env!("SUPERCOV_ENGINE_SOURCE_SHA256"))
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
        // What is left out of it is comments and spacing, which is a third
        // and more, and a process reads each of its bytes as a character.
        let printed = |functions: &str| {
            let script = format!("({{{functions}}})");
            let allocator = oxc_allocator::Allocator::default();
            let parsed =
                oxc_parser::Parser::new(&allocator, &script, oxc_span::SourceType::cjs()).parse();
            assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
            oxc_codegen::Codegen::new()
                .with_options(oxc_codegen::CodegenOptions::minify())
                .build(&parsed.program)
                .code
        };
        let functions = own_functions();
        let small = without_comments(&functions);
        assert!(printed(&small) == printed(&functions));
        assert!(small.len() < functions.len() * 2 / 3 && script.is_ascii());
        assert_eq!(
            without_comments("/* a\n * b */\n\n  // c\n  let d = `\n  // e\n`;\n"),
            "let d = `\n  // e\n`;\n"
        );
        assert_eq!(without_comments(""), "");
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
            E::UnsafeSourcePath("../a.js".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "src/a.js: disk full",
                "failed to instrument src/a.js: an internal error: boom",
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
        prepare_javascript_frontend(&workspace, &project).unwrap();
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
        let runtime = workspace
            .join(RUNTIME_DIRECTORY)
            .join(SHARED_BROWSER_RUNTIME);
        assert!(
            fs::read_to_string(runtime)
                .unwrap()
                .starts_with("if (!globalThis.process?.versions?.node) (() => {")
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(workspace);
    }
}
