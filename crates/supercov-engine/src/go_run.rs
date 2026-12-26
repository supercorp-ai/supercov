//! Public, isolated Go coverage run lifecycle.
//!
//! Supercov owns the probes here, which means it rewrites the module's own
//! sources. That cannot happen in the user's tree, so the run copies the
//! project into an isolated workspace, instruments it there, and runs the
//! user's command against the copy. Nothing in the tree the author edits is
//! touched.
//!
//! Two facts about `go test` shape the rest:
//!
//! - It builds and runs **one test binary per package**, each its own process
//!   with its own probe array. So each test package writes its own evidence
//!   file and the run merges them, rather than every process racing to write
//!   one path.
//! - It **caches** successful results. A cached package does not run, so it
//!   records nothing, and a run that silently measured half a suite is worse
//!   than one that took longer. The run adds `-count=1` when the command does
//!   not already say otherwise, and says so.

use crate::fault_fs as fs;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::{
    frontend_protocol::validate_frontend_report_request,
    go_instrumenter::{RUNTIME_ALIAS, RUNTIME_IMPORT, rewrite},
    go_project::{PreparedGoProject, go_integrity_inputs, module_path},
    go_test_harness::{probe_size_file, synthesized_harness},
    integrity::{FrontendIntegrityInputs, create_explicit_run_integrity},
    lifecycle::{
        ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
        recover_abandoned_runs, remove_stored_tree_deferred,
    },
    orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan},
    owned_evidence::{
        OwnedRunInputs, OwnedTestOutcome, build_frontend_run, go_coverage_model, go_declaration,
        merge_evidence, read_evidence,
    },
    process_supervision::{CommandSpec, SupervisionOptions},
    run_store::{RawEvidenceMetadata, RunMetadata, RunTimings},
    workspace::{canonicalize_simplified, prepare_cached_workspace, recover_cached_workspace},
};

/// Where the runtime package lands inside the workspace.
///
/// A directory whose name begins with `_`: the Go tool leaves those out of
/// `./...` and builds them when a file imports one, which every rewritten
/// file does. Under a plain name the package was listed with the project's
/// own in every run, `?  example.com/shop/supercov_runtime  [no test files]`.
/// Go 1.22 to 1.27 import it alike.
const RUNTIME_DIRECTORY: &str = "_supercov_runtime";

const RUNTIME_SOURCE: &str = include_str!("../runtime-assets/go/supercov/supercov.go");
/// The generic wrappers a decision used as a value calls, in a file of its
/// own behind `go1.18`, so a module older than generics still builds the rest.
const RUNTIME_VALUES_SOURCE: &str = include_str!("../runtime-assets/go/supercov/values.go");
/// Strong mutation's switches and their generic helpers, behind `go1.21`.
const RUNTIME_STRONG_SOURCE: &str = include_str!("../runtime-assets/go/supercov/strong.go");
/// Weak mutation's value probes, behind `go1.21`.
const RUNTIME_MUTANTS_SOURCE: &str = include_str!("../runtime-assets/go/supercov/mutants.go");
const RUNTIME_SIZE_SOURCE: &str = include_str!("../runtime-assets/go/supercov/size.go");
/// The array the probes store into, and what stands in for it in a build with
/// the race detector.
const RUNTIME_HITS_SOURCE: &str = include_str!("../runtime-assets/go/supercov/hits.go");
const RUNTIME_RACE_SOURCE: &str = include_str!("../runtime-assets/go/supercov/race.go");
const RUNTIME_RACE_WINDOWS_SOURCE: &str =
    include_str!("../runtime-assets/go/supercov/race_windows.go");

/// The runtime package's directory in a module's copy.
pub(crate) const RUNTIME_DIRECTORY_NAME: &str = RUNTIME_DIRECTORY;

/// The runtime package's files, by name.
pub(crate) fn runtime_files() -> [(&'static str, &'static str); 8] {
    [
        ("supercov.go", RUNTIME_SOURCE),
        ("hits.go", RUNTIME_HITS_SOURCE),
        ("race.go", RUNTIME_RACE_SOURCE),
        ("race_windows.go", RUNTIME_RACE_WINDOWS_SOURCE),
        ("values.go", RUNTIME_VALUES_SOURCE),
        ("strong.go", RUNTIME_STRONG_SOURCE),
        ("mutants.go", RUNTIME_MUTANTS_SOURCE),
        (SIZE_FILE, RUNTIME_SIZE_SOURCE),
    ]
}

/// The runtime's file that says how many probes its array holds, written for
/// each module.
const SIZE_FILE: &str = "size.go";

/// The generated file that arms the runtime and binds each test.
const HARNESS_FILE: &str = "supercov_generated_test.go";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectGoRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// Credit every test with what it reached, by running the package's tests
    /// one at a time.
    ///
    /// Probes are a store into one array the whole process shares, so a test
    /// that called `t.Parallel()` can only be credited with its own work if
    /// nothing else is running while it does it. `-parallel 1` is what buys
    /// that, and what it costs is the suite's own parallelism -- which is why
    /// it is asked for rather than assumed.
    #[serde(default)]
    pub exact_attribution: bool,
    /// Supercov's own program, which `go test` starts its linker and vet
    /// through (`crate::go_tools`). Without one they run each time.
    #[serde(default)]
    pub program: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectGoRunResult {
    pub run_id: String,
    pub run_directory: PathBuf,
    pub exit_code: i32,
    pub tests: usize,
    /// Test functions `go test` ran that no evidence can be credited to: one
    /// that called `t.Parallel()`, and every Example or Fuzz target. What they
    /// reached counts run-wide, so a run of nothing but these is a measured
    /// run with no per-test attribution -- which is a different thing from an
    /// empty suite, and the summary has to be able to say which it was.
    pub unattributed: usize,
    pub source_files: usize,
    /// Source files that did not parse, and so carry no obligations. A hole in
    /// the denominator travels with the number it was taken out of.
    pub unparseable_sources: usize,
    /// Test files that did not parse. Their tests still run and still reach
    /// what they reach; what is lost is the announcement that would name them
    /// for it.
    pub unparseable_tests: usize,
    pub packages: usize,
    pub recovered_runs: Vec<String>,
    pub metadata: RunMetadata,
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

/// One package whose tests will run, and where its evidence lands.
#[derive(Debug, Clone)]
struct GoTestPackage {
    /// Directory relative to the workspace root, `/`-separated, `.` for the
    /// module root.
    directory: String,
    evidence: PathBuf,
    /// Which file declared each test, so a result can point at its source.
    declared_in: BTreeMap<String, String>,
    /// What ran here and announced nothing: parallel tests, Examples, Fuzz
    /// targets.
    unattributed: BTreeSet<String>,
}

struct InstrumentedWorkspace {
    project: PreparedGoProject,
    packages: Vec<GoTestPackage>,
    /// Test files that did not parse, with the reason. They cost the tests
    /// they declare their attribution and nothing else.
    unparseable_tests: Vec<(String, String)>,
    /// What to keep of the test files for the next run (`go_kept`).
    keep_tests: Option<Vec<u8>>,
}

fn directory_of(relative: &str) -> String {
    match relative.rsplit_once('/') {
        Some((directory, _)) => directory.to_owned(),
        None => ".".to_owned(),
    }
}

/// The `package` a Go file declares.
///
/// Scanned rather than parsed: the clause is the first thing in a Go file that
/// is not a comment, so stripping comments and reading the next word gets the
/// same answer as a parse for a fraction of the cost — and preparing a project
/// already parses every file once, which is enough.
fn package_name(source: &str) -> Option<String> {
    package_clause(source).map(|(_, name)| name.to_owned())
}

/// Where the package clause starts, and the package it names: only blank
/// space and comments precede it in Go, so no parse is needed to find it.
fn package_clause(source: &str) -> Option<(usize, &str)> {
    let bytes = source.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let rest = &source[at..];
        if rest.starts_with("//") {
            at += rest.find('\n').map_or(rest.len(), |end| end + 1);
        } else if rest.starts_with("/*") {
            // An unterminated comment is not Go; there is no clause to find.
            at += rest.find("*/").map_or(rest.len(), |end| end + 2);
        } else if bytes[at].is_ascii_whitespace() {
            at += 1;
        } else {
            return rest
                .strip_prefix("package")
                .and_then(|rest| rest.strip_prefix(|c: char| c.is_ascii_whitespace()))
                .and_then(|rest| rest.split_whitespace().next())
                // The instrumented text ends the clause with `;`, as the
                // rewriter writes an import on the same line.
                .map(|name| name.trim_end_matches(';'))
                // `package (` names no package: it is not Go.
                .filter(|name| name.starts_with(|c: char| c.is_alphabetic() || c == '_'))
                .map(|name| (at, name));
        }
    }
    None
}

#[track_caller]
fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// A copy's file under the name Go is to report it by: the project's own.
///
/// Go puts a file's path, as the compiler read it, into every stack trace,
/// so a panic under Supercov named the copy: `…/.supercov/workspaces/
/// workspace/shop/crypto.go:24`. A line directive is how Go is told that a
/// file stands for another. It is the comment form, in front of the package
/// clause on the clause's own line and naming that line, so the file gains
/// no line: what reads the file as it lies, a coverage profile, counts the
/// same lines as what reads it through the directive, a stack trace. The
/// rewriting adds no line of its own either.
fn named_for_the_project(project: &Path, relative: &str, text: &str) -> String {
    let Some((at, _)) = package_clause(text) else {
        return text.to_owned();
    };
    let line = text[..at].rfind('\n').map_or(0, |end| end + 1);
    if text[line..at].starts_with(LINE_DIRECTIVE) {
        return text.to_owned();
    }
    // Rows and columns as the compiler counts them: lines by `\n`, columns
    // in bytes.
    let (row, column) = (text[..line].matches('\n').count(), at - line);
    // With the platform's separator all along: Go writes the file's name as
    // it is given here, and on Windows `pkg/inner/inner.go` after the
    // project's directory came out as `pkg/inner/inner.go` in a compile
    // error where Go alone writes `pkg\inner\inner.go`.
    let named = relative
        .split('/')
        .fold(project.to_path_buf(), |path, part| path.join(part));
    format!(
        "{}{LINE_DIRECTIVE}{}:{}:{}*/{}",
        &text[..at],
        named.display(),
        row + 1,
        column + 1,
        &text[at..]
    )
}

const LINE_DIRECTIVE: &str = "/*line ";

#[track_caller]
fn write(path: &Path, contents: &str) -> Result<(), String> {
    // Every path written is a name joined onto a directory.
    let parent = path.parent().unwrap_or(path);
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// A file-system-safe name for a package's evidence, so two packages cannot
/// collide on one path.
/// Where a run's test packages write their evidence: beside the copy, and the
/// same for every run of it. Each test package's harness names this path in
/// its source, so a path of the run's own made every run's test files new
/// bytes, and Go compiled every package with tests and linked every test
/// binary again, where the same bytes are served from its build cache. Only
/// the run holding the copy's lock writes here, and it empties it first.
fn stable_evidence_directory(root: &Path, workspace: &Path) -> PathBuf {
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    workspace
        .parent()
        .unwrap_or(workspace)
        .join(format!(".{name}.go-evidence"))
}

/// `directory`, emptied: what an earlier run of this copy left is not this
/// run's, and a package that writes nothing now must not be read as having
/// written that.
fn fresh_evidence_directory(root: &Path, directory: &Path) -> Result<(), String> {
    crate::lifecycle::remove_scratch_tree_deferred(root, directory)
        .map_err(said)
        // fault-site: go-run.fresh-evidence-directory
        .and_then(|_| fs::create_dir_all(directory).map_err(said))
}

/// An error as its message.
fn said(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn evidence_name(directory: &str) -> String {
    let slug = directory
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>();
    format!("{slug}.bin")
}

/// Rewrite the workspace in place: instrumented sources, the runtime package
/// they import, a probe array per package, and a harness per test package.
/// A workspace's sources rewritten with probes: the project, each module's
/// runtime import, the probe count every package reserves, and the package
/// of each source directory.
struct InstrumentedSources {
    project: PreparedGoProject,
    runtimes: Vec<(String, String)>,
    probe_count: usize,
    source_packages: BTreeMap<String, String>,
}

impl InstrumentedSources {
    /// The runtime a file imports: its module's.
    fn import_for(&self, relative: &str) -> &str {
        runtime_for(&self.runtimes, relative)
    }
}

/// The runtime a file imports, of the modules' runtimes longest first.
/// `relative` names a file, never a module's directory itself.
fn runtime_for<'a>(runtimes: &'a [(String, String)], relative: &str) -> &'a str {
    runtimes
        .iter()
        .find(|(directory, _)| directory == "." || relative.starts_with(&format!("{directory}/")))
        .map(|(_, import)| import.as_str())
        .unwrap_or_default()
}

fn instrument_sources(
    project_root: &Path,
    workspace: &Path,
    files: crate::go_project::GoFiles,
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
    tags: &str,
    keep: bool,
) -> Result<InstrumentedSources, String> {
    let project =
        crate::go_project::prepare_go_project(workspace, project_root, files, roots, tags, keep)?;

    // A go.work repository has several modules and no module at its root, so
    // each gets a runtime of its own: an import is resolved against the module
    // that names it, and one module cannot import a package inside another.
    let members = crate::go_project::workspace_modules(workspace);
    let directories = if members.is_empty() {
        vec![".".to_owned()]
    } else {
        members.into_iter().collect::<Vec<_>>()
    };
    let mut runtimes: Vec<(String, String)> = Vec::new();
    // Probe ids are handed out across the whole module, so every package's
    // probes are indices into one array.
    let probe_count = project.probe_slots;
    let size = probe_size_file(probe_count);
    // The root at least.
    directories.iter().try_for_each(|directory| -> Result<(), String> {
        let at = workspace.join(directory);
        let module = module_path(&at).ok_or_else(|| {
            format!(
                "{}: no module path in go.mod, so Supercov cannot name the package its runtime is imported from",
                at.display()
            )
        })?;
        runtime_files().into_iter().try_for_each(|(name, contents)| {
            let contents = if name == SIZE_FILE { size.as_str() } else { contents };
            // fault-site: go-run.instrument-sources.write-1
            write(&at.join(RUNTIME_DIRECTORY).join(name), contents)
        })?;
        runtimes.push((directory.clone(), format!("{module}/{RUNTIME_DIRECTORY}")));
        Ok(())
    })?;
    // Longest first, so a nested module wins over the root it sits under.
    runtimes.sort_by_key(|(directory, _)| std::cmp::Reverse(directory.len()));
    let mut sources = InstrumentedSources {
        project,
        runtimes,
        probe_count,
        source_packages: BTreeMap::new(),
    };

    // A directory's package is the one most of its files declare: one behind
    // a constraint the build leaves out can name another (`package main` for
    // a tool), and a generated file in that package stops the real one
    // compiling. Its tests vote too, an external `p_test` for `p`, since they
    // are built with the package a generated file has to join.
    let mut declared: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for relative in &sources.project.files.tests {
        if let Some(name) = package_name(&read(&project_root.join(relative))?) {
            let name = name
                .strip_suffix("_test")
                .map_or(name.clone(), str::to_owned);
            declared
                .entry(directory_of(relative))
                .or_default()
                .push(name);
        }
    }
    for (relative, instrumented) in &sources.project.instrumented {
        let instrumented = instrumented.replace(RUNTIME_IMPORT, sources.import_for(relative));
        let path = workspace.join(relative);
        if let Some(name) = package_name(&instrumented) {
            declared
                .entry(directory_of(relative))
                .or_default()
                .push(name);
        }
        // fault-site: go-run.instrument-sources.write-2
        write(
            &path,
            &named_for_the_project(project_root, relative, &instrumented),
        )?;
    }
    let measured: BTreeSet<String> = sources
        .project
        .instrumented
        .iter()
        .map(|(relative, _)| directory_of(relative))
        .collect();
    let source_packages: BTreeMap<String, String> = declared
        .into_iter()
        .filter(|(directory, _)| measured.contains(directory))
        .map(|(directory, names)| {
            let mut counts =
                names
                    .into_iter()
                    .fold(Vec::<(usize, String)>::new(), |mut counts, name| {
                        match counts.iter_mut().find(|(_, seen)| *seen == name) {
                            Some((count, _)) => *count += 1,
                            None => counts.push((1, name)),
                        }
                        counts
                    });
            // The first of the most declared, so a tie goes to the tests.
            let best = counts
                .iter()
                .enumerate()
                .fold(
                    0,
                    |best, (index, (count, _))| {
                        if *count > counts[best].0 { index } else { best }
                    },
                );
            (directory, counts.swap_remove(best).1)
        })
        .collect();
    sources.source_packages = source_packages;
    Ok(sources)
}

fn instrument_workspace(
    project_root: &Path,
    workspace: &Path,
    evidence_directory: &Path,
    serialised: bool,
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
    tags: &str,
) -> Result<InstrumentedWorkspace, String> {
    let files = crate::go_project::discover_go_files(workspace)?;
    // Each test file's text is instrumented on its own, so all of them are
    // read first and instrumented side by side, and beside the sources; what
    // is written stays in order, file by file.
    let literal_of = |directory: &str| {
        evidence_directory
            .join(evidence_name(directory))
            .to_string_lossy()
            .replace('\\', "\\\\")
    };
    let sources = files
        .tests
        .iter()
        .map(|relative| read(&workspace.join(relative)).map(|source| (relative.clone(), source)))
        .collect::<Result<Vec<_>, _>>()?;
    let instrument_tests = || {
        // A parse apiece is worth a thread: gin has 50 test files.
        let named = sources
            .iter()
            .filter(|(_, source)| package_name(source).is_some())
            .collect::<Vec<_>>();
        let tests = named
            .iter()
            .map(|(relative, source)| crate::go_kept::Test {
                text: source,
                evidence: literal_of(&directory_of(relative)),
            })
            .collect::<Vec<_>>();
        let (files, keep) = crate::go_kept::instrument_tests(project_root, &tests, serialised);
        let files = named
            .into_iter()
            .zip(files)
            .map(|((relative, source), file)| (relative.as_str(), (source, file)))
            .collect::<BTreeMap<_, _>>();
        (files, keep)
    };
    let (instrumented_sources, (mut instrumented_tests, keep_tests)) =
        std::thread::scope(|scope| {
            let tests = crate::threads::spawn_scoped(scope, instrument_tests);
            let instrumented =
                instrument_sources(project_root, workspace, files, roots, tags, true);
            let tests = tests.join().unwrap_or_else(crate::threads::rethrow);
            (instrumented, tests)
        });
    let InstrumentedSources {
        mut project,
        runtimes,
        probe_count,
        source_packages,
    } = instrumented_sources?;
    let import_for = |relative: &str| runtime_for(&runtimes, relative);
    let mut unparseable_tests: Vec<(String, String)> = Vec::new();

    let mut by_directory: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for relative in &project.files.tests {
        by_directory
            .entry(directory_of(relative))
            .or_default()
            .push(relative);
    }

    let mut packages = Vec::new();
    for (directory, tests) in by_directory {
        let evidence = evidence_directory.join(evidence_name(&directory));
        let evidence_literal = literal_of(&directory);
        let mut declared_in = BTreeMap::new();
        let mut unattributed = BTreeSet::new();
        let mut declares_test_main = false;
        // The harness joins whichever package the tests are in. A directory
        // can hold both `foo` and `foo_test` files; the internal one wins,
        // because that is where the instrumented sources are.
        let mut harness_package: Option<String> = None;
        // Grouped from the tests, so a directory has one at least.
        tests
            .into_iter()
            .try_for_each(|relative| -> Result<(), String> {
                let path = workspace.join(relative);
                // One that names no package joins none.
                let Some((source, file)) = instrumented_tests.remove(relative.as_str()) else {
                    return Ok(());
                };
                let name = package_name(source).expect("it was instrumented for its package");
                // The package a harness joins is read from the text, so it is
                // known whether or not the file parses -- and a package whose only
                // test file is unreadable still needs one.
                let internal = source_packages.get(&directory) == Some(&name);
                if internal || harness_package.is_none() {
                    harness_package = Some(name);
                }
                let file = match file {
                    Ok(file) => file,
                    Err(error) => {
                        // Taking the run down with it is the reflex a source file
                        // was corrected for, and it is worse here: a test file
                        // need not even be in the build for Supercov to refuse the
                        // suite the toolchain just passed. What it costs is the
                        // attribution of the tests it declares, because there is
                        // nowhere to put the announcement. What they reach still
                        // counts run-wide, like any execution no test could claim.
                        project.manifest.limitations.push(
                            crate::go_project::unparseable_limitation(relative, &error.to_string()),
                        );
                        unparseable_tests.push((relative.clone(), error.to_string()));
                        // A TestMain nobody could read is still a TestMain, and Go
                        // permits one per package. Synthesising a second does not
                        // fail to measure, it fails to build -- so this is scanned
                        // for rather than parsed for, which is the one question
                        // that cannot go unanswered.
                        declares_test_main |= declares_test_main_textually(source);
                        return Ok(());
                    }
                };
                declares_test_main |= file.declares_test_main;
                for test in &file.tests {
                    declared_in.insert(test.clone(), relative.clone());
                }
                unattributed.extend(file.unattributed.iter().cloned());
                // Written also when nothing in it changed, for its name.
                // fault-site: go-run.instrument-workspace.write-test
                write(
                    &path,
                    &named_for_the_project(
                        project_root,
                        relative,
                        &rewrite(source, &file.edits).replace(RUNTIME_IMPORT, import_for(relative)),
                    ),
                )?;
                Ok(())
            })?;
        let Some(package) = harness_package else {
            continue;
        };
        // fault-site: go-run.instrument-workspace
        write(
            &workspace.join(&directory).join(HARNESS_FILE),
            &synthesized_harness(
                &package,
                RUNTIME_ALIAS,
                import_for(&format!("{directory}/x.go")),
                probe_count,
                &project.decision_widths,
                &evidence_literal,
                declares_test_main,
            ),
        )?;
        packages.push(GoTestPackage {
            directory,
            evidence,
            declared_in,
            unattributed,
        });
    }
    Ok(InstrumentedWorkspace {
        project,
        packages,
        unparseable_tests,
        keep_tests,
    })
}

/// Whether a file declares `TestMain`, read from the text rather than a tree.
///
/// Only ever asked of a file that did not parse, which is exactly when there
/// is no tree to ask. It errs towards seeing one: believing in a `TestMain`
/// that is not there costs the package Supercov's own harness, while missing
/// one that is there declares it twice and the package stops compiling.
fn declares_test_main_textually(source: &str) -> bool {
    source.split("func TestMain").skip(1).any(|rest| {
        rest.trim_start()
            .strip_prefix('(')
            .is_some_and(|arguments| arguments.contains("testing.M"))
    })
}

/// What the run adds to Go's flags, given the command and the `GOFLAGS` it
/// would have run with: `-count=1`, since `go test` caches a package that
/// passed and a cached package does not run, so it records nothing; and, for
/// `--exact-attribution`, `-parallel=1`, so tests calling `t.Parallel()`
/// resume one at a time and each is the only test running when its probes
/// fire. A flag the author already set, on the command line or in
/// `GOFLAGS`, stays theirs. Through `GOFLAGS` they reach every `go test` the
/// command starts -- from a Makefile or a script as much as directly -- Go
/// leaves them out of commands that do not take them, and a flag the
/// command names itself still wins. Returns the new `GOFLAGS`, if any, and
/// which of the two it added.
fn go_flags(
    command: &[String],
    ambient: Option<&str>,
    exact_attribution: bool,
) -> (Option<String>, bool, bool) {
    let named = |flag: &str| {
        command
            .iter()
            .map(String::as_str)
            .chain(ambient.unwrap_or_default().split_whitespace())
            .any(|argument| {
                argument
                    .strip_prefix('-')
                    .map(|rest| rest.strip_prefix('-').unwrap_or(rest))
                    .is_some_and(|rest| {
                        rest == flag
                            || rest
                                .strip_prefix(flag)
                                .is_some_and(|value| value.starts_with('='))
                    })
            })
    };
    let fresh = !named("count");
    let serial = exact_attribution && !named("parallel");
    let added = [fresh.then_some("-count=1"), serial.then_some("-parallel=1")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let flags = (!added.is_empty()).then(|| {
        ambient
            .into_iter()
            .filter(|flags| !flags.trim().is_empty())
            .chain(added)
            .collect::<Vec<_>>()
            .join(" ")
    });
    (flags, fresh, serial)
}

/// The directory of the recording `go` and the file it appends to, where
/// a `go` is on PATH to stand in front of.
#[cfg(unix)]
fn go_recorder(work: &Path) -> Option<(PathBuf, PathBuf)> {
    which::which("go")
        .ok()
        .and_then(|real| recorder_in(work, &real).ok())
}

/// The recording `go` in front of `real`, written into `work`.
#[cfg(unix)]
fn recorder_in(work: &Path, real: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    let directory = work.join("go-recorder");
    let log = work.join("go-invocations.log");
    let quoted = |path: &Path| path.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = test ]; then\n  {{ for argument in \"$@\"; do printf '%s\\037' \"$argument\"; done; printf '\\n'; }} >> '{}'\nfi\nexec '{}' \"$@\"\n",
        quoted(&log),
        quoted(real)
    );
    let shim = directory.join("go");
    fs::create_dir_all(&directory)?;
    fs::write(&shim, script)?;
    fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))?;
    Ok((directory, log))
}

#[cfg(not(unix))]
fn go_recorder(_work: &Path) -> Option<(PathBuf, PathBuf)> {
    None
}

/// What separates the entries of PATH.
#[cfg(windows)]
const PATH_SEPARATOR: &str = ";";
#[cfg(not(windows))]
const PATH_SEPARATOR: &str = ":";

/// `environment` with the recording `go` first on PATH.
fn with_go_recorder(
    mut environment: Vec<(OsString, OsString)>,
    recorder: Option<&(PathBuf, PathBuf)>,
) -> Vec<(OsString, OsString)> {
    let Some((directory, _)) = recorder else {
        return environment;
    };
    let mut path = directory.as_os_str().to_owned();
    if let Some((_, existing)) = environment.iter().find(|(name, _)| name == "PATH") {
        path.push(PATH_SEPARATOR);
        path.push(existing);
    }
    environment.retain(|(name, _)| name != "PATH");
    environment.push(("PATH".into(), path));
    environment
}

/// Where the `go test` invocations of a command, as its last run with
/// mutants recorded them, are kept: `.supercov/go-invocations/<digest>.json`.
pub(crate) fn go_invocations_path(root: &Path, command: &[String]) -> PathBuf {
    let digest = crate::stable_ids::digest(&[&command.join("\0")]);
    root.join(".supercov/go-invocations")
        .join(format!("{}.json", &digest[..16]))
}

fn save_go_invocations(root: &Path, command: &[String], log: &Path) {
    let text = fs::read_to_string(log).unwrap_or_default();
    let invocations = text
        .lines()
        .map(|line| {
            line.split('\u{1f}')
                .filter(|argument| !argument.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|arguments| !arguments.is_empty())
        .collect::<Vec<_>>();
    let path = go_invocations_path(root, command);
    let _ = fs::create_dir_all(path.with_file_name(""));
    let _ = fs::write(&path, serde_json::to_vec(&invocations).expect("plain data"));
}

/// The `go test` invocations a command's last run with mutants recorded.
/// The build tags `command` gives `go test`, or, where it wraps it (`make
/// test`), those its last run with mutants started `go test` with: what
/// the type checker's facts for the value probes are asked under. `GOFLAGS`
/// reaches the type checker as it reaches `go test`.
fn build_tags(root: &Path, command: &[String]) -> String {
    crate::go_strong::recorded_flags(
        crate::go_strong::go_flags(command),
        &recorded_go_invocations(root, command),
    )
    .tags
}

pub fn recorded_go_invocations(root: &Path, command: &[String]) -> Vec<Vec<String>> {
    fs::read(go_invocations_path(root, command))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Whether the run lists its mutants: `SUPERCOV_MUTANTS` is `1` or `true`.
pub(crate) fn mutants_requested() -> bool {
    switched_on(std::env::var("SUPERCOV_MUTANTS").ok())
}

/// Whether a switch's variable, set to `value`, turns it on: `1` or `true`.
fn switched_on(value: Option<String>) -> bool {
    value.is_some_and(|value| matches!(value.trim(), "1" | "true"))
}

/// A test's status as the run keeps it: an Example's outcome is checked
/// after it returns, where no record of it reaches, so it ran `unknown`; a
/// command that passed passed every one of them.
fn kept_status(status: &str, exit_code: i32) -> String {
    if status == "unknown" && exit_code == 0 {
        "passed".to_owned()
    } else {
        status.to_owned()
    }
}

/// The fingerprint a later query compares against the stored run.
pub fn current_go_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<crate::run_store::RunIntegrity, String> {
    // fault-site: go-run.current-go-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = crate::go_project::discover_go_files(&root)?;
    let mut inputs = go_integrity_inputs(&files, command);
    crate::source_discovery::fold_roots_into_configuration(
        &mut inputs.execution_configuration,
        source_roots,
    );
    create_explicit_run_integrity(&root, &inputs, &FrontendIntegrityInputs::embedded_go())
        .map_err(|error| error.to_string())
}

pub fn run_direct_go(
    request: &DirectGoRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectGoRunResult, String> {
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    let total_started = Instant::now();
    let initialization_started = Instant::now();
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    let initialization_ms = elapsed_ms(initialization_started);
    let work_directory = root.join(".supercov/work").join(&request.run_id);
    // Whether the tests were measured. A run that failed before that has no
    // evidence worth keeping; one that failed after has evidence that cost the
    // suite its wall clock.
    let measured = std::cell::Cell::new(false);
    // Where the test packages write their evidence, once the copy is known.
    let evidence_path = std::cell::RefCell::new(None::<PathBuf>);
    let result = (|| {
        let recovered_runs = recover_abandoned_runs(&root, &request.started_at)
            .map_err(|error| error.to_string())?;
        if !recovered_runs.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] recovered abandoned run(s): {}",
                recovered_runs.join(", ")
            );
        }

        let adapter_started = Instant::now();
        let files = crate::go_project::discover_go_files(&root)?;
        let source_roots = crate::source_discovery::configured_source_roots(
            &std::env::vars().collect::<std::collections::BTreeMap<_, _>>(),
        );
        let mut integrity_inputs = go_integrity_inputs(&files, &request.command);
        crate::source_discovery::fold_roots_into_configuration(
            &mut integrity_inputs.execution_configuration,
            source_roots.as_deref(),
        );
        let source_inputs =
            crate::source_capture::capture(&root, "go", integrity_inputs.assertion_paths())?;
        let integrity = create_explicit_run_integrity(
            &root,
            &integrity_inputs,
            &FrontendIntegrityInputs::embedded_go(),
        )
        .map_err(|error| error.to_string())?;

        let workspace_started = Instant::now();
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        let workspace =
            prepare_cached_workspace(&root, &lock, &[]).map_err(|error| error.to_string())?;
        let evidence_directory = stable_evidence_directory(&root, &workspace);
        evidence_path.replace(Some(evidence_directory.clone()));
        fresh_evidence_directory(&root, &evidence_directory)?;
        // Decided before instrumenting, because whether a parallel test can be
        // announced depends on whether anything will be running beside it.
        let (go_flags, forced_fresh, serialised) = go_flags(
            &request.command,
            std::env::var("GOFLAGS").ok().as_deref(),
            request.exact_attribution,
        );
        let ambient = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
        let roots = crate::source_discovery::ExplicitSourceRoots::from_environment_in(
            &root, &workspace, &ambient,
        )
        .map_err(|error| error.to_string())?;
        let mut instrumented = instrument_workspace(
            &root,
            &workspace,
            &evidence_directory,
            serialised,
            roots.as_ref(),
            &build_tags(&root, &request.command),
        )?;
        let workspace_preparation_ms = elapsed_ms(workspace_started);
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected Go; instrumenting {} source file(s) across {} test package(s) in isolated workspace {}",
            instrumented.project.instrumented.len(),
            instrumented.packages.len(),
            workspace.display()
        );
        for (file, reason) in &instrumented.project.unparseable {
            let _ = writeln!(
                diagnostics,
                "[supercov] could not parse {file}: {reason}; it carries no obligations"
            );
        }
        for (file, reason) in &instrumented.unparseable_tests {
            let _ = writeln!(
                diagnostics,
                "[supercov] could not parse {file}: {reason}; the tests it declares run unattributed and what they reach counts run-wide"
            );
        }
        if instrumented.packages.is_empty() {
            return Err(
                "no Go test packages were found, so a run would measure nothing: Supercov needs at least one _test.go file"
                    .into(),
            );
        }
        // A file that does not parse is a hole in the denominator, and one
        // hole is reported and measured around. Every file being a hole is not
        // a hole: there is no denominator left, and a run of nothing satisfies
        // every floor there is. Reporting that as success with exit 0 is the
        // failure mode most likely to go unnoticed, so it is refused here the
        // same way a project with no test package is.
        if instrumented.project.instrumented.is_empty()
            && !instrumented.project.files.sources.is_empty()
        {
            return Err(format!(
                "none of the {} Go source file(s) could be parsed, so the run would measure a denominator of nothing: {}",
                instrumented.project.files.sources.len(),
                instrumented
                    .project
                    .unparseable
                    .iter()
                    .map(|(file, reason)| format!("{file}: {reason}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }

        if serialised {
            let _ = writeln!(
                diagnostics,
                "[supercov] added -parallel=1 for --exact-attribution: a test that calls t.Parallel() can only be credited with what it reached when nothing else is running. Your suite runs in order, which is slower."
            );
        }
        if forced_fresh {
            let _ = writeln!(
                diagnostics,
                "[supercov] added -count=1: `go test` caches passing packages, and a cached package does not run, so it would record no coverage"
            );
        }
        // A run that lists its mutants records each `go test` the command
        // starts, through a `go` of its own on PATH: a strong pass builds
        // its test binaries with their flags, from `make test` or a script
        // as much as from `go test` itself.
        let recorder = mutants_requested()
            .then(|| go_recorder(&work_directory))
            .flatten();
        let kept_tools = root.join(".supercov/cache/go-tools");
        let ran_before = crate::go_tools::ran_before(&kept_tools);
        let unchanged = crate::go_tools::unchanged(
            &kept_tools,
            &serde_json::to_string(&integrity.fingerprint).expect("plain data"),
        );
        let ambient_flags = std::env::var("GOFLAGS").ok();
        // A pass over the mutants builds with the flags recorded: the
        // command's own.
        let measured_command = if recorder.is_some() {
            request.command.clone()
        } else {
            crate::go_tools::without_debug_information(&request.command, ambient_flags.as_deref())
        };
        let environment = with_go_recorder(
            // The run's id, for a test that wants to know it is measured;
            // and Go's flags where Supercov added any.
            crate::rust_runtime::measured_environment(
                std::env::vars_os(),
                go_flags.map(|value| ("GOFLAGS", value)),
                &request.run_id,
            ),
            recorder.as_ref(),
        );
        let command = crate::go_tools::with_kept_tools(
            &measured_command,
            ambient_flags.as_deref(),
            request
                .program
                .as_deref()
                .filter(|_| ran_before && unchanged),
            &kept_tools,
        );
        // After an edit, what the last run's `go test` compiled is known.
        let ahead = request
            .program
            .as_deref()
            .filter(|_| ran_before && !unchanged)
            .and_then(|program| {
                let ahead = crate::go_ahead::Ahead::start(
                    work_directory.join("go-ahead"),
                    crate::go_ahead::kept_for(&root, &measured_command, &environment),
                    environment.clone(),
                )
                .ok()?;
                let command = ahead.command(&measured_command, ambient_flags.as_deref(), program);
                Some((ahead, command))
            });
        let (ahead, command) = match ahead {
            Some((ahead, command)) => (Some(ahead), command),
            None => (None, command),
        };
        let test_started = Instant::now();
        let tests_began = std::time::SystemTime::now();
        let plan = ExecutionPlan {
            preparation: Vec::new(),
            test: ExecutionPhase {
                name: "test".into(),
                kind: PhaseKind::Test,
                command: CommandSpec {
                    program: command[0].clone().into(),
                    arguments: command[1..].iter().map(OsString::from).collect(),
                    cwd: workspace.clone(),
                    environment: Some(environment),
                    captured_output: None,
                    keep_failed_output: false,
                    console: Some(crate::workspace::console_names(&root, &workspace)),
                },
            },
        };
        let options = SupervisionOptions::from_environment().map_err(|error| error.to_string())?;
        // What is in the copy now is Supercov's; what the command adds to
        // it or changes is the command's, and belongs in the project.
        let before = crate::workspace::workspace_output_baseline(&workspace)
            .map_err(|error| error.to_string())?;
        let source_inputs = source_inputs.manifest_beside_tests(&root);
        crate::lifecycle::sweep_replaced_beside_tests(&root);
        // Waited for where the run ends, however it does.
        let keep = (
            instrumented.project.keep.take(),
            instrumented.keep_tests.take(),
        );
        let _kept = (keep != (None, None)).then(|| {
            let root = root.clone();
            crate::threads::spawn(move || {
                crate::go_kept::write(&root, keep.0.as_deref(), keep.1.as_deref())
            })
        });
        let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())?;
        let test_command_ms = elapsed_ms(test_started);
        ahead.into_iter().for_each(crate::go_ahead::Ahead::end);
        crate::go_tools::drop_unused(&kept_tools, tests_began);
        // `go test -coverprofile=cover.out` left no `cover.out` in the
        // project, a golden file a test rewrote stayed in the copy, and a
        // step after the tests that reads either found the old one or none.
        // Every Go file in the copy is rewritten and stays there.
        let rewritten = instrumented
            .project
            .files
            .sources
            .iter()
            .chain(&instrumented.project.files.tests)
            .map(PathBuf::from)
            .collect::<BTreeSet<_>>();
        let outputs = crate::workspace::sync_outputs_of(
            crate::workspace::CommandOutputs::Go,
            &root,
            &workspace,
            &before,
            &rewritten,
        )
        .map_err(|error| error.to_string())?;
        for line in crate::workspace::describe_command_outputs(&outputs) {
            let _ = writeln!(diagnostics, "{line}");
        }
        if let Some(signal) = execution.interrupted_signal {
            return Err(format!(
                "the test command was interrupted by {}; no run was published",
                signal.name()
            ));
        }
        let exit_code = execution.exit_code;
        if let Some((_, log)) = &recorder {
            save_go_invocations(&root, &request.command, log);
        }

        let publication_started = Instant::now();
        let mut parts = Vec::new();
        let mut outcomes = Vec::new();
        let mut silent = Vec::new();
        // There are test packages: a run with none was refused above.
        instrumented
            .packages
            .iter()
            .try_for_each(|package| -> Result<(), String> {
                let Ok(bytes) = fs::read(&package.evidence) else {
                    silent.push(package.directory.clone());
                    return Ok(());
                };
                let mut evidence = read_evidence(&bytes)
                    .map_err(|error| format!("{}: {error}", package.evidence.display()))?;
                crate::owned_evidence::merge_repeated(&mut evidence, |_| true);
                for test in &mut evidence.tests {
                    test.package = package.directory.clone();
                }
                for test in &evidence.tests {
                    outcomes.push(OwnedTestOutcome {
                        name: test.name.clone(),
                        runner: test.runner.clone(),
                        package: package.directory.clone(),
                        file: package.declared_in.get(&test.name).cloned(),
                        status: kept_status(&test.status, exit_code),
                        attributed: !test.unattributed,
                        setup: false,
                    });
                }
                parts.push(evidence);
                Ok(())
            })?;
        if !silent.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] {} test package(s) wrote no evidence and are absent from this run: {}",
                silent.len(),
                silent.join(", ")
            );
        }
        let mut evidence = merge_evidence(parts);
        crate::owned_evidence::read_ends(&mut evidence, &instrumented.project.probes);
        crate::owned_evidence::order_decisions(&mut evidence, &instrumented.project.decision_slots);
        let unattributed = instrumented
            .packages
            .iter()
            .map(|package| package.unattributed.len())
            .sum::<usize>();
        // What the run reached, whether or not a test can be named for it. A
        // package whose every test calls `t.Parallel()` announces nothing by
        // design -- the coverage is real and simply has no owner -- and
        // discarding the run there threw away the lines, branches and MC/DC of
        // a fully measured suite. `t.Parallel()` is idiomatic Go: one reported
        // codebase calls it in 935 of its 1144 test files.
        let reached_something = evidence.global.iter().any(|total| *total != 0);
        if outcomes.is_empty() && !reached_something {
            let because = if unattributed > 0 {
                format!(
                    "; {unattributed} test(s) ran without being able to announce themselves (t.Parallel, Example or Fuzz) and reached nothing measured either"
                )
            } else {
                String::new()
            };
            return Err(format!(
                "no Go test recorded evidence (the command exited {exit_code}); a run that measured nothing is not published{because}"
            ));
        }
        measured.set(true);
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &instrumented.project.manifest,
            probes: &instrumented.project.probes,
            evidence: &evidence,
            outcomes: &outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: go_coverage_model(),
        });
        // Before anything is written: a run that cannot be read back is not a
        // run, and finding that out at publication is far better than finding
        // it out when someone asks for the report.
        validate_frontend_report_request(&run.declaration, &run.request)
            .map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let mut entries = run.archive_entries();
        // `SUPERCOV_MUTANTS=1` (as `supercov mutants` measures): the
        // mutants of every file measured, listed with the run.
        if mutants_requested() {
            entries.push(crate::evidence_archive::EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(&crate::mutant_list::MutantsFile::listed(
                    crate::go_mutants::GO,
                    crate::go_mutants::MUTANT_SET,
                    instrumented.project.mutants.clone(),
                ))
                .expect("plain data serializes"),
            });
        }
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
        let (raw, archived) = crate::lifecycle::archive_entries(entries, inputs, &archive_path)?;
        let evidence_publication_ms = elapsed_ms(publication_started);

        let timings = RunTimings {
            initialization_ms,
            workspace_preparation_ms,
            adapter_setup_ms,
            instrumented_build_ms: 0.0,
            test_command_ms,
            evidence_publication_ms,
        };
        let metadata = RunMetadata {
            id: request.run_id.clone(),
            started_at: request.started_at.clone(),
            duration_ms: elapsed_ms(total_started),
            command: request.command.clone(),
            test_exit_code: Some(exit_code),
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
            copy: Some(lock.copy()),
            merged_across: None,
            recorded_by: None,
            companions: None,
            supersedes: None,
            measured_as: None,
            metrics: None,
        };
        let run_directory = publish_archived_run(&root, &metadata, &archive_path, archived)
            .map_err(|error| error.to_string())?;
        // fault-site: go-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        let result = DirectGoRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: outcomes
                .iter()
                .map(|outcome| outcome.name.as_str())
                .collect::<BTreeSet<_>>()
                .len(),
            unattributed,
            source_files: instrumented.project.instrumented.len(),
            unparseable_sources: instrumented.project.unparseable.len(),
            unparseable_tests: instrumented.unparseable_tests.len(),
            packages: instrumented.packages.len(),
            recovered_runs,
            metadata,
        };
        // Freeing each name and probe one by one was a tenth of what a run
        // took of its own: the process that made them ends here.
        std::mem::forget((instrumented.project, evidence, run));
        Ok(result)
    })();
    let result = result.map_err(|error| {
        if !measured.get() {
            return error;
        }
        // Measured, so the copy, and where its packages wrote, is known.
        let evidence = evidence_path
            .borrow()
            .clone()
            .expect("the evidence directory is known once the tests ran");
        note_kept_evidence(&root, &evidence, &request.run_id, error)
    });
    if result.is_err() {
        let _ = remove_stored_tree_deferred(&root, &work_directory);
    }
    let release = lock.release().map_err(|error| error.to_string());
    match (result, release) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

/// The file a server's main package gains: it arms the runtime and starts
/// the clock its windows are harvested on.
const SERVER_FILE: &str = "supercov_server.go";

/// Go measured inside a browser suite's run: a server its tests drive, built
/// from the copy the suite runs in by `go run` or `go build` in the command.
/// Its sources there are rewritten with probes, and each main package arms
/// the runtime in server mode: windows of what ran, harvested on a clock and
/// given to the browser test running throughout each, by time. A binary
/// built before the run is not this one and is not measured.
pub struct GoServer {
    project: PreparedGoProject,
    integrity: crate::run_store::RunIntegrity,
    source_inputs: crate::source_manifest::Inputs,
    source_roots: Option<Vec<String>>,
    directory: PathBuf,
}

impl GoServer {
    /// Instrument the copy's Go sources for a server, or None when the
    /// project has no Go module or no main package.
    pub fn prepare(
        root: &Path,
        workspace: &Path,
        run_id: &str,
        command: &[String],
    ) -> Result<Option<Self>, String> {
        if !workspace.join("go.mod").is_file()
            && crate::go_project::workspace_modules(workspace).is_empty()
        {
            return Ok(None);
        }
        let files = crate::go_project::discover_go_files(root)?;
        if files.sources.is_empty() {
            return Ok(None);
        }
        let ambient = std::env::vars().collect::<BTreeMap<_, _>>();
        // Roots named for the JavaScript source may hold no Go at all.
        let Ok(roots) = crate::source_discovery::ExplicitSourceRoots::from_environment_in(
            root, workspace, &ambient,
        ) else {
            return Ok(None);
        };
        if roots
            .as_ref()
            .is_some_and(|roots| !files.sources.iter().any(|file| roots.contains(file)))
        {
            return Ok(None);
        }
        let source_roots = crate::source_discovery::configured_source_roots(&ambient);
        let mut integrity_inputs = go_integrity_inputs(&files, command);
        crate::source_discovery::fold_roots_into_configuration(
            &mut integrity_inputs.execution_configuration,
            source_roots.as_deref(),
        );
        let source_inputs =
            crate::source_capture::capture(root, "go", integrity_inputs.assertion_paths())?;
        let integrity = create_explicit_run_integrity(
            root,
            &integrity_inputs,
            &FrontendIntegrityInputs::embedded_go(),
        )
        .map_err(|error| error.to_string())?;
        let sources = crate::go_project::discover_go_files(workspace).and_then(|files| {
            instrument_sources(
                root,
                workspace,
                files,
                roots.as_ref(),
                &build_tags(root, command),
                false,
            )
        })?;
        let widths = sources
            .project
            .decision_widths
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let mains = sources
            .source_packages
            .iter()
            .filter(|(_, package)| *package == "main")
            .collect::<Vec<_>>();
        // A directory has a package only for a file instrumented in it.
        if mains.is_empty() {
            return Ok(None);
        }
        mains.into_iter().try_for_each(|(directory, _)| {
            // fault-site: go-run.prepare.write
            write(
                &workspace.join(directory).join(SERVER_FILE),
                &format!(
                    "// Code generated by Supercov. DO NOT EDIT.\n\npackage main\n\nimport {RUNTIME_ALIAS} \"{}\"\n\nfunc init() {{\n\t{RUNTIME_ALIAS}.Serve({}, []uint8{{{widths}}})\n}}\n",
                    sources.import_for(&format!("{directory}/x.go")),
                    sources.probe_count,
                ),
            )
        })?;
        let directory = root.join(".supercov/work").join(run_id).join("go");
        // fault-site: go-run.prepare.create-dir-all
        fs::create_dir_all(directory.join("evidence")).map_err(|error| error.to_string())?;
        Ok(Some(Self {
            project: sources.project,
            integrity,
            source_inputs,
            source_roots,
            directory,
        }))
    }

    /// The source this server was instrumented from.
    pub fn source_fingerprint(&self) -> String {
        self.integrity.fingerprint.source.clone()
    }

    pub fn source_files(&self) -> usize {
        self.project.instrumented.len()
    }

    /// What the suite's environment needs for a server it builds to write
    /// its windows.
    pub fn environment(&self) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "SUPERCOV_GO_SERVER_EVIDENCE_DIR".into(),
            self.directory.join("evidence").display().to_string(),
        )])
    }

    /// Publish what the server ran as a Go run of its own: each window
    /// credited, by time, to the one browser test whose span it falls in;
    /// what no single test's does is no test's. None when no instrumented
    /// server ran, or no window fell in a test.
    /// Build what the server ran as a run of its own, to be published under
    /// the metadata the returned step is given. None when no instrumented
    /// server ran, or no browser test reported.
    pub fn build_run<'a>(
        self,
        root: &'a Path,
        _evidence_run_id: &str,
        _run: &RunMetadata,
        served: &[crate::served_tests::ServedTest],
        _diagnostics: &mut dyn Write,
    ) -> Result<Option<crate::served_tests::PreparedRun<'a>>, String> {
        if !crate::owned_server::has_run(root, &self.directory, "go", served)? {
            return Ok(None);
        }
        let served = served.to_vec();
        Ok(Some(Box::new(move |metadata, diagnostics| {
            crate::owned_server::publish(
                root,
                crate::owned_server::OwnedServer {
                    language: "Go",
                    declaration: go_declaration(),
                    environment: "go",
                    coverage_model: go_coverage_model(),
                    manifest: &self.project.manifest,
                    probes: &self.project.probes,
                    widths: &self.project.decision_widths,
                    integrity: &self.integrity,
                    source_inputs: &self.source_inputs,
                    source_roots: self.source_roots.clone(),
                    directory: &self.directory,
                    source_files: self.project.instrumented.len(),
                },
                metadata,
                &served,
                diagnostics,
            )
        })))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_run_with_mutants_records_each_go_test_its_command_starts() {
        let work =
            std::env::temp_dir().join(format!("supercov-go-recorder-{}", std::process::id()));
        let real = Path::new("/bin/echo");
        let (directory, log) = recorder_in(&work, real).unwrap();
        assert!(directory.join("go").is_file());
        // Each step of writing it failing leaves no recorder.
        for fault in ["fs.create_dir_all", "fs.write", "fs.set_permissions"] {
            let failed = crate::fault::during(fault, || recorder_in(&work, real));
            assert!(failed.is_err(), "{fault}");
        }
        let shim = directory.join("go");
        std::process::Command::new(&shim)
            .args(["test", "-tags", "a b", "./..."])
            .output()
            .unwrap();
        std::process::Command::new(&shim)
            .arg("version")
            .output()
            .unwrap();
        let root = work.join("project");
        let command = ["make".to_owned(), "test".to_owned()];
        save_go_invocations(&root, &command, &log);
        assert_eq!(
            recorded_go_invocations(&root, &command),
            [["test", "-tags", "a b", "./..."]]
        );
        assert!(recorded_go_invocations(&root, &["other".to_owned()]).is_empty());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn the_recording_go_goes_first_on_path() {
        let recorder = (PathBuf::from("/r"), PathBuf::from("/r/log"));
        let with = |environment: Vec<(OsString, OsString)>| {
            with_go_recorder(environment, Some(&recorder))
                .into_iter()
                .find(|(name, _)| name == "PATH")
                .map(|(_, value)| value)
        };
        assert_eq!(
            with(vec![("PATH".into(), "/bin".into())]),
            Some(OsString::from(format!("/r{PATH_SEPARATOR}/bin")))
        );
        assert_eq!(with(Vec::new()), Some(OsString::from("/r")));
        assert!(with_go_recorder(Vec::new(), None).is_empty());
    }

    #[test]
    fn mutants_are_asked_for_with_one_or_true_and_examples_pass_with_their_command() {
        assert!(switched_on(Some(" 1 ".into())));
        assert!(switched_on(Some("true".into())));
        assert!(!switched_on(Some("0".into())));
        assert!(!switched_on(None));
        assert_eq!(kept_status("unknown", 0), "passed");
        assert_eq!(kept_status("unknown", 1), "unknown");
        assert_eq!(kept_status("failed", 0), "failed");
    }

    use super::*;

    /// The copy's evidence directory is emptied before a run: an earlier
    /// run's file is gone. One outside the project's store is refused.
    #[test]
    fn the_evidence_directory_starts_each_run_empty() {
        let root = std::env::temp_dir().join(format!(
            "supercov-go-evidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let directory = root.join(".supercov/workspaces/workspace/.p.go-evidence");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("old.bin"), b"earlier").unwrap();
        fresh_evidence_directory(&root, &directory).unwrap();
        assert!(directory.is_dir());
        assert!(!directory.join("old.bin").exists());
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        assert!(fresh_evidence_directory(&root, &elsewhere).is_err());
        fs::remove_dir_all(&root).ok();
    }

    /// A file that does not parse is named for the project as it stands.
    #[test]
    fn a_file_that_does_not_parse_is_left_as_written() {
        assert_eq!(
            named_for_the_project(Path::new("/shop"), "a.go", "package (\n"),
            "package (\n"
        );
    }

    #[test]
    fn the_package_clause_is_found_past_whatever_precedes_it() {
        // A build tag, a licence header, a block comment: all of them sit
        // above the clause in real Go, and a reader that took the first line
        // would find none of them.
        assert_eq!(package_name("package main\n").as_deref(), Some("main"));
        // An identifier may start with `_`.
        assert_eq!(
            package_name("package _internal\n").as_deref(),
            Some("_internal")
        );
        assert_eq!(
            package_name("//go:build linux\n\n// Copyright.\npackage worker\n").as_deref(),
            Some("worker")
        );
        assert_eq!(
            package_name("/*\nA package comment\nspanning lines.\n*/\npackage doc\n").as_deref(),
            Some("doc")
        );
        assert_eq!(
            package_name("/* one line */ package inline\n").as_deref(),
            Some("inline")
        );
        // A trailing comment is not part of the name.
        assert_eq!(
            package_name("package api // the public surface\n").as_deref(),
            Some("api")
        );
        assert_eq!(package_name("import \"fmt\"\n"), None);
    }

    /// `go test` skips a package whose result it has cached, and a package
    /// that does not run records nothing; `--exact-attribution` needs tests
    /// to run one at a time. Both go in through GOFLAGS, after whatever
    /// GOFLAGS held, unless the author already set them anywhere.
    #[test]
    fn go_flags_add_only_what_the_author_did_not_set() {
        let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        for (command, ambient, exact, expected) in [
            (
                "go test ./...",
                None,
                false,
                (Some("-count=1"), true, false),
            ),
            ("make test", None, false, (Some("-count=1"), true, false)),
            (
                "go test ./...",
                None,
                true,
                (Some("-count=1 -parallel=1"), true, true),
            ),
            (
                "go test ./...",
                Some("-mod=vendor"),
                false,
                (Some("-mod=vendor -count=1"), true, false),
            ),
            (
                "go test ./...",
                Some("  "),
                false,
                (Some("-count=1"), true, false),
            ),
            ("go test -count=3", None, false, (None, false, false)),
            ("go test -count 3", None, false, (None, false, false)),
            ("go test --count=2", None, false, (None, false, false)),
            ("make test", Some("-count=2"), false, (None, false, false)),
            (
                "go test -parallel 4 ./...",
                None,
                true,
                (Some("-count=1"), true, false),
            ),
            (
                "make test",
                Some("-parallel=2 -count=1"),
                true,
                (None, false, false),
            ),
            (
                "go test -countx",
                None,
                false,
                (Some("-count=1"), true, false),
            ),
        ] {
            let (flags, fresh, serial) = go_flags(&words(command), ambient, exact);
            assert_eq!(
                (flags.as_deref(), fresh, serial),
                expected,
                "{command} {ambient:?} {exact}"
            );
        }
    }

    #[test]
    fn each_package_gets_an_evidence_file_of_its_own() {
        // One test binary per package, each its own process: sharing a path
        // would mean the last one to finish overwrote everyone else.
        assert_ne!(evidence_name("internal/auth"), evidence_name("internal/db"));
        assert_eq!(evidence_name("."), "_.bin");
        assert!(!evidence_name("internal/auth").contains('/'));
    }

    #[test]
    fn a_test_main_is_seen_in_a_file_nothing_could_parse() {
        // Only ever asked of a file that did not parse, which is exactly when
        // there is no tree to ask. Missing a real one declares a second
        // TestMain and the package stops compiling, so this errs towards
        // seeing one -- but not so far that any mention of the word counts.
        assert!(declares_test_main_textually(
            "package p\n\nfunc TestMain(m *testing.M) {\n\tos.Exit(m.Run())\n}\n"
        ));
        // Spacing is the author's business.
        assert!(declares_test_main_textually(
            "package p\n\nfunc TestMain( m  *testing.M ) {}\n"
        ));
        assert!(declares_test_main_textually(
            "package p\n\nfunc TestMain(m *testing.M) { broken( }\n"
        ));

        // `TestMainHelper` is an ordinary function whose name starts with the
        // word, exactly as `Testify` is not a test.
        assert!(!declares_test_main_textually(
            "package p\n\nfunc TestMainHelper(t *testing.T) {}\n"
        ));
        // A test that merely takes a *testing.T is not the package's harness.
        assert!(!declares_test_main_textually(
            "package p\n\nfunc TestMain(t *testing.T) {}\n"
        ));
        assert!(!declares_test_main_textually(
            "package p\n\n// func TestMain\n"
        ));
        assert!(!declares_test_main_textually("package p\n"));
    }

    /// The package clause past comments, the runtime of the module a file
    /// is in, and the flags Supercov adds only where the command has none.
    #[test]
    fn go_package_runtime_and_command_flags_read_the_way_go_does() {
        assert_eq!(
            package_name("// c\n/* b */ package main\n").as_deref(),
            Some("main")
        );
        assert_eq!(package_name("/* never closed").as_deref(), None);
        assert_eq!(package_name("").as_deref(), None);
        let runtimes = vec![
            ("svc/api".to_owned(), "example.com/api/rt".to_owned()),
            (".".to_owned(), "example.com/rt".to_owned()),
        ];
        assert_eq!(runtime_for(&runtimes, "svc/api/h.go"), "example.com/api/rt");
        assert_eq!(runtime_for(&runtimes, "svc/apix/h.go"), "example.com/rt");
        assert_eq!(
            runtime_for(&[("svc".to_owned(), "r".to_owned())], "other/x.go"),
            ""
        );
    }

    fn temporary_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "supercov-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(&root.join("go.mod"), "module example.com/m\n\ngo 1.22\n").unwrap();
        root
    }

    fn go_request(root: &Path, command: &[&str]) -> DirectGoRunRequest {
        DirectGoRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            exact_attribution: false,
            program: None,
        }
    }

    const SOURCE: &str = "package m\n\nfunc One() int {\n\treturn 1\n}\n";

    #[test]
    fn a_file_already_named_by_a_line_directive_is_left_as_it_is() {
        let text = "/*line elsewhere.go:1:1*/package m\n";
        assert_eq!(named_for_the_project(Path::new("/p"), "m.go", text), text);
    }

    #[test]
    fn a_package_s_files_vote_its_probe_file_s_package_and_its_tests_its_harness() {
        let root = temporary_root("go-votes");
        // A test behind a constraint names another package; two sources
        // outvote it.
        write(
            &root.join("lib/a.go"),
            "package lib\n\nfunc A() int {\n\treturn 1\n}\n",
        )
        .unwrap();
        write(
            &root.join("lib/b.go"),
            "package lib\n\nfunc B() int {\n\treturn 2\n}\n",
        )
        .unwrap();
        write(
            &root.join("lib/tool_test.go"),
            "//go:build tools\n\npackage main\n",
        )
        .unwrap();
        // A file the grammar reads without a package clause votes for none.
        write(&root.join("lib/c.go"), "func C() int {\n\treturn 3\n}\n").unwrap();
        // Only external tests: the harness joins the first.
        write(&root.join("ext.go"), SOURCE).unwrap();
        for name in ["a_test.go", "b_test.go"] {
            write(
                &root.join(name),
                "package m_test\n\nimport \"testing\"\n\nfunc TestX(t *testing.T) {}\n",
            )
            .unwrap();
        }
        // A test file with no package clause votes for nothing and joins no
        // harness.
        write(&root.join("none/n.go"), "package none\n\nfunc N() {}\n").unwrap();
        write(&root.join("none/n_test.go"), "// nothing here\n").unwrap();
        let instrumented =
            instrument_workspace(&root, &root, &root.join("evidence"), false, None, "").unwrap();
        let size = root.join(RUNTIME_DIRECTORY).join(SIZE_FILE);
        let size = fs::read_to_string(size).unwrap();
        assert!(size.contains("const size = 1024\n"), "{size}");
        let harness = fs::read_to_string(root.join(HARNESS_FILE)).unwrap();
        assert!(harness.contains("package m_test\n"), "{harness}");
        assert!(!root.join("none").join(HARNESS_FILE).exists());
        let packages = instrumented
            .packages
            .iter()
            .map(|package| package.directory.as_str())
            .collect::<Vec<_>>();
        assert_eq!(packages, [".", "lib"]);
        // A workspace that cannot be listed is refused.
        assert!(
            instrument_workspace(&root, &root.join("gone"), &root, false, None, "")
                .is_err_and(|error| error.contains("could not read"))
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_go_run_refuses_an_empty_command() {
        let root = std::env::temp_dir().join("supercov-go-empty-command-never-created");
        let error = run_direct_go(&go_request(&root, &[]), &mut Vec::new()).unwrap_err();
        assert_eq!(error, "test command must not be empty");
        assert!(!root.exists());
    }

    #[test]
    fn a_project_without_test_packages_is_refused_before_its_command_runs() {
        let root = temporary_root("go-no-tests");
        write(&root.join("m.go"), SOURCE).unwrap();
        // A run whose process died before it cleaned up.
        let abandoned = "2026-01-01T00-00-00-000Z";
        fs::create_dir_all(root.join(".supercov/work").join(abandoned)).unwrap();
        crate::lifecycle::write_run_state(
            &root,
            &crate::lifecycle::RunState {
                id: abandoned.into(),
                pid: u32::MAX,
                root: root.display().to_string(),
                workspace: root.display().to_string(),
                started_at: "start".into(),
                updated_at: "update".into(),
                status: crate::lifecycle::RunStateStatus::Testing,
                signal: None,
                error: None,
            },
        )
        .unwrap();
        let marker = root.join("ran");
        let command = format!("touch {}", marker.display());
        let mut diagnostics = Vec::new();
        let error = run_direct_go(
            &go_request(&root, &["sh", "-c", &command]),
            &mut diagnostics,
        )
        .unwrap_err();
        assert!(
            error.starts_with("no Go test packages were found"),
            "{error}"
        );
        assert!(!marker.exists());
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains(&format!("recovered abandoned run(s): {abandoned}")),
            "{diagnostics}"
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn parallel_tests_that_reached_nothing_are_named_in_the_refusal() {
        let root = temporary_root("go-parallel");
        write(&root.join("m.go"), SOURCE).unwrap();
        write(
            &root.join("m_test.go"),
            "package m\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {\n\tt.Parallel()\n\tOne()\n}\n",
        )
        .unwrap();
        // Told not to cache, the run adds no -count=1 of its own.
        let mut diagnostics = Vec::new();
        let error =
            run_direct_go(&go_request(&root, &["true", "-count=1"]), &mut diagnostics).unwrap_err();
        assert!(
            error.contains("1 test(s) ran without being able to announce themselves"),
            "{error}"
        );
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(!diagnostics.contains("added -count=1"), "{diagnostics}");
        assert!(
            diagnostics.contains("1 test package(s) wrote no evidence"),
            "{diagnostics}"
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_project_of_tests_alone_runs_its_command() {
        let root = temporary_root("go-tests-only");
        write(
            &root.join("m_test.go"),
            "package m\n\nimport \"testing\"\n\nfunc TestNothing(t *testing.T) {}\n",
        )
        .unwrap();
        let error = run_direct_go(&go_request(&root, &["true"]), &mut Vec::new()).unwrap_err();
        assert!(error.starts_with("no Go test recorded evidence"), "{error}");
        fs::remove_dir_all(&root).ok();
    }

    /// Where the first copy's test packages write their evidence.
    #[cfg(unix)]
    fn copy_evidence(root: &Path) -> PathBuf {
        let workspace = crate::workspace::copy_path(root, 1).unwrap();
        stable_evidence_directory(root, &workspace)
    }

    /// Evidence of `probes` probes, the first reached, and no test.
    #[cfg(unix)]
    fn evidence_reaching_the_first_of(probes: usize) -> Vec<u8> {
        let mut bytes = (probes as u64).to_le_bytes().to_vec();
        for index in 0..probes {
            bytes.extend(u64::from(index == 0).to_le_bytes());
        }
        bytes.extend(0_u64.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        bytes
    }

    // Driven by a shell command.
    #[cfg(unix)]
    #[test]
    fn code_reached_with_no_test_to_name_is_still_a_run() {
        // Every test called t.Parallel(): nothing could be credited, and what
        // they reached is the run's.
        let root = temporary_root("go-unnamed");
        write(&root.join("m.go"), SOURCE).unwrap();
        write(
            &root.join("m_test.go"),
            "package m\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {\n\tt.Parallel()\n}\n",
        )
        .unwrap();
        let probes = crate::go_project::prepare_go_project(
            &root,
            &root,
            crate::go_project::discover_go_files(&root).unwrap(),
            None,
            "",
            false,
        )
        .unwrap()
        .probes
        .len();
        let prepared = root.with_extension("bin");
        fs::write(&prepared, evidence_reaching_the_first_of(probes)).unwrap();
        let request = go_request(&root, &["cp", "", ""]);
        let evidence = copy_evidence(&root).join("_.bin");
        let command = [
            "cp".to_owned(),
            prepared.display().to_string(),
            evidence.display().to_string(),
        ];
        let request = DirectGoRunRequest {
            command: command.to_vec(),
            ..request
        };
        let result = run_direct_go(&request, &mut Vec::new()).unwrap();
        assert_eq!(result.tests, 0);
        assert_eq!(result.unattributed, 1);
        assert!(result.run_directory.exists());

        // Measured and then not published: what was measured is kept.
        let run_id = "2026-01-03T00-00-00-000Z";
        let evidence = copy_evidence(&root).join("_.bin");
        let runs = root.join(".supercov/runs");
        let command = format!(
            "cp {} {} && rm -rf {runs} && touch {runs}",
            prepared.display(),
            evidence.display(),
            runs = runs.display()
        );
        let request = DirectGoRunRequest {
            command: vec!["sh".into(), "-c".into(), command],
            run_id: run_id.into(),
            ..request
        };
        let error = run_direct_go(&request, &mut Vec::new()).unwrap_err();
        assert!(
            error.contains("the tests were measured and the run could not be published"),
            "{error}"
        );
        fs::remove_file(&prepared).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_server_needs_a_module_sources_and_a_main_package() {
        let root = temporary_root("go-server");
        let command = ["npm".to_owned(), "test".to_owned()];
        let prepare = |root: &Path| {
            GoServer::prepare(root, root, "2026-01-02T00-00-00-000Z", &command)
                .unwrap()
                .is_none()
        };
        // A module with nothing in it.
        assert!(prepare(&root));
        // A library is no server.
        write(&root.join("m.go"), SOURCE).unwrap();
        assert!(prepare(&root));
        // No module at all, then only a workspace's.
        fs::remove_file(root.join("go.mod")).unwrap();
        assert!(prepare(&root));
        write(&root.join("go.work"), "go 1.22\n\nuse ./svc\n").unwrap();
        write(
            &root.join("svc/go.mod"),
            "module example.com/svc\n\ngo 1.22\n",
        )
        .unwrap();
        assert!(prepare(&root));
        fs::remove_dir_all(&root).ok();
    }
}
