//! Doctests for the owned Rust frontend, measured one doctest at a time.
//!
//! `cargo test` runs doctests, and for a long time the owned frontend did not:
//! it built with `cargo test --no-run`, ran each libtest case in its own
//! process, and never asked rustdoc for anything. A crate whose only test was
//! a doctest reported zero tests and succeeded.
//!
//! rustdoc gives a stable toolchain exactly two handles on doctest execution,
//! and this module is built on nothing else:
//!
//! * Cargo honours `RUSTDOC`, so this program stands in for rustdoc during
//!   `cargo test --doc`, sees the exact arguments for each package, and calls
//!   the real rustdoc as many times as it needs.
//! * rustdoc runs every compiled doctest binary through the `--test-runtool`
//!   it is given, so this program receives each binary before it runs.
//!
//! What a binary is depends on the edition. From edition 2024 rustdoc merges
//! a package's doctests into one libtest harness whose arguments are baked in
//! at compile time -- `--list` and `--exact` on the command line are ignored
//! -- and which runs one case per process only through rustdoc's own
//! protocol: with `RUSTDOC_DOCTEST_BIN_PATH` set it spawns that program once
//! per case with `RUSTDOC_DOCTEST_RUN_NB_TEST` naming the case's index, and a
//! process with only the index set runs that one case and exits. rustdoc
//! sorts doctests by name before generating the harness, so the index is the
//! position in sorted order, which is also the order the harness prints. The
//! child this module supplies runs its case under its own evidence directory,
//! and the runtool reads the case's name off the harness's own output. Every
//! non-ignored, non-`no_run` case spawns a child, so nothing is inferred.
//!
//! Earlier editions, and cases rustdoc cannot merge, compile to one binary per
//! doctest, and rustdoc names none of them for the runtool. A list pass
//! learns the names. Each serial batch identifies the active test by
//! libtest's output. Large full listings can share the work across
//! workers, with the selection checked before and after each run. A
//! standalone case outside a batch gets its name in the environment.
//!
//! Every case ends up with the name rustdoc gives it -- `src/lib.rs - classify
//! (line 1)` -- its status as rustdoc's harness reported it, and the evidence
//! directory its own process wrote, or none for a case that never ran. When
//! the accounting does not balance the run fails rather than attribute
//! evidence to a guess.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use serde::{Deserialize, Serialize};

use crate::{
    coverage_report::{ExecutionScope, RawTestResult, TestProvenance},
    rust_project::PreparedRustProject,
    rust_test_runner::{
        CargoTestInvocation, RustCargoExecutionSelection, RustTestRunnerError, capped_rustflags,
        instrumented_stack_environment, io_error, relative_source, rustc_sysroot, snapshot_reader,
    },
};

/// Set on `cargo test --doc` so this program, named as `RUSTDOC`, knows it is
/// the wrapper and where the run collects results.
pub const WRAPPER_ROOT_ENV: &str = "SUPERCOV_DOCTEST_WRAPPER_ROOT";
const RECORDER_ENV: &str = "SUPERCOV_DOCTEST_RECORDER";
/// The rustdoc the wrapper calls.
pub const REAL_RUSTDOC_ENV: &str = "SUPERCOV_DOCTEST_REAL_RUSTDOC";
/// The one doctest a per-name rustdoc invocation runs; the runtool inherits it.
pub const NAME_ENV: &str = "SUPERCOV_DOCTEST_NAME";
/// Where a merged harness's children record themselves, and which binary they run.
pub const CHILD_DIR_ENV: &str = "SUPERCOV_DOCTEST_CHILD_DIR";
pub const CHILD_BINARY_ENV: &str = "SUPERCOV_DOCTEST_CHILD_BINARY";
/// rustdoc's own protocol for merged doctest harnesses.
pub const RUSTDOC_BIN_PATH_ENV: &str = "RUSTDOC_DOCTEST_BIN_PATH";
pub const RUSTDOC_RUN_NB_TEST_ENV: &str = "RUSTDOC_DOCTEST_RUN_NB_TEST";
/// The serial harness's output, shared with the runtool it starts.
const BATCH_OUTPUT_ENV: &str = "SUPERCOV_DOCTEST_BATCH_OUTPUT";
/// The argument that puts this program in runtool mode.
pub const RUNTOOL_MODE_ARGUMENT: &str = "__doctest-runner";

// ---------------------------------------------------------------- records

/// One doctest as the run reports it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctestCase {
    pub name: String,
    /// `passed`, `failed` or `skipped`, from the harness line rustdoc printed.
    pub status: String,
    /// The evidence directory the case's own process wrote; none for a case
    /// that never ran (ignored, `no_run`, `compile_fail`).
    pub evidence: Option<PathBuf>,
}

/// Everything the wrapper learned about one package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDoctests {
    pub package: String,
    pub manifest_dir: PathBuf,
    pub cases: Vec<DoctestCase>,
    /// How many doctests the package has, selected or not.
    #[serde(default)]
    pub listed: usize,
    /// rustdoc's combined exit code over every pass.
    pub exit_code: i32,
}

/// What the runtool recorded for one binary it was handed.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Invocation {
    /// A merged harness: its printed lines, in order, and the child each
    /// spawned (by index).
    Merged { cases: Vec<MergedCase> },
    /// One standalone binary. Its status comes from the harness,
    /// which also accounts for tests that are expected to panic.
    Standalone { name: String, evidence: PathBuf },
    /// A merged harness that matched no case in a per-name pass.
    EmptyHarness,
    /// A binary run in the list pass; nothing to attribute.
    Listed,
}

#[derive(Debug, Serialize, Deserialize)]
struct MergedCase {
    name: String,
    status: String,
    evidence: Option<PathBuf>,
}

/// What a merged harness's child recorded for its case.
#[derive(Debug, Serialize, Deserialize)]
struct ChildRecord {
    index: usize,
    exit_code: i32,
    evidence: PathBuf,
}

// ------------------------------------------------------------ engine side

/// rustdoc's reports on Cargo's standard output, one for each package under
/// the `Doc-tests <package>` line Cargo wrote for it on standard error. Cargo
/// runs the packages one after another, so both are in that order, and a
/// report is its package's while every doctest it names is one of that
/// package's. When the two cannot be paired the reports are given as they
/// came.
fn doctest_reports(
    stdout: &str,
    stderr: &str,
    packages: &[PackageDoctests],
    quiet: bool,
) -> Vec<crate::rust_libtest_report::Announced> {
    use crate::rust_libtest_report::Announced;
    let mut reports = Vec::<String>::new();
    for line in stdout.split_inclusive('\n') {
        if line.starts_with("running ") || reports.is_empty() {
            reports.push(String::new());
        }
        reports
            .last_mut()
            .expect("a report was just started")
            .push_str(line);
    }
    reports.retain(|report| !report.trim().is_empty());
    let named = |name: &str| name.replace('-', "_");
    // Cargo may colour its word for the line.
    let plain = |line: &str| {
        let mut text = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(at) = rest.find('\u{1b}') {
            text.push_str(&rest[..at]);
            rest = rest[at..].find('m').map_or("", |end| &rest[at + end + 1..]);
        }
        text.push_str(rest);
        text
    };
    let headings = stderr
        .lines()
        .filter(|line| plain(line).trim_start().starts_with("Doc-tests "))
        .collect::<Vec<_>>();
    // Under `cargo test -q` Cargo writes no line for a package, and the
    // packages are taken in the order it ran them.
    let mut announced = Vec::new();
    if headings.is_empty() {
        announced.extend(packages.iter().map(|package| (None, package)));
    }
    for heading in &headings {
        let written = plain(heading);
        let package = written.trim_start().trim_start_matches("Doc-tests ").trim();
        let Some(package) = packages
            .iter()
            .find(|candidate| named(&candidate.package) == named(package))
        else {
            announced.clear();
            break;
        };
        announced.push((Some((*heading).to_owned()), package));
    }
    let mut merged = Vec::new();
    let mut next = 0;
    for (heading, package) in announced {
        let its = reports[next..]
            .iter()
            .take_while(|report| {
                crate::rust_libtest_report::reported_tests(report)
                    .iter()
                    .all(|test| package.cases.iter().any(|case| case.name == *test))
            })
            .map(String::as_str)
            .collect::<Vec<_>>();
        next += its.len();
        merged.push(Announced {
            heading,
            // rustdoc is not run for a package none of whose doctests were
            // asked for; it would have reported that it ran none.
            report: if its.is_empty() {
                crate::rust_libtest_report::unasked_report(package.listed)
            } else {
                crate::rust_libtest_report::merged_report(
                    &its,
                    quiet,
                    &package
                        .cases
                        .iter()
                        .map(|case| (case.name.as_str(), case.status.as_str()))
                        .collect::<Vec<_>>(),
                )
            },
        });
    }
    if next == reports.len() && !merged.is_empty() {
        merged
    } else if reports.is_empty() {
        Vec::new()
    } else {
        vec![Announced {
            heading: None,
            report: reports.concat(),
        }]
    }
}

/// Run the doctests through `cargo test --doc` with this program as rustdoc,
/// then read back what the wrapper recorded for each package.
pub(crate) fn run_doctests(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
    selection: &RustCargoExecutionSelection,
    root: &Path,
    run_id: &str,
    diagnostics: &mut Vec<u8>,
    overall_exit: &mut i32,
) -> Result<Vec<(RawTestResult, Vec<crate::coverage_report::EventRef>)>, RustTestRunnerError> {
    // fault-site: rust-owned-doctests.packages
    fs::create_dir_all(root.join("packages")).map_err(io_error)?;
    let program = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(io_error)?;
    let real_rustdoc = real_rustdoc(std::env::var_os("RUSTDOC"), project, invocation)?;
    // In a group of its own, as a libtest case is: a deadline or a stop
    // reaches the doctests rustdoc runs, not Cargo alone.
    let output = crate::child_signal_guard::test_output(
        Command::new(&invocation.program)
            .args(&selection.doctest_arguments)
            .current_dir(&project.workspace_root)
            .env("CARGO_TARGET_DIR", &project.target_directory)
            .env("RUSTFLAGS", capped_rustflags(project, invocation))
            .env("RUSTDOC", &program)
            .env(WRAPPER_ROOT_ENV, root)
            .env(REAL_RUSTDOC_ENV, &real_rustdoc)
            .env(
                RECORDER_ENV,
                project.collector_directory().unwrap_or_default(),
            )
            .env(crate::rust_runtime::PROBE_TOKEN_ENV, &project.probes.token)
            .env(crate::rust_runtime::RUN_ID_ENV, run_id),
        None,
        None,
    )
    .map(|(output, _)| output)
    .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    let exit = output.status.code().unwrap_or(1);

    let mut packages = Vec::new();
    let mut errors = Vec::new();
    // Losing an entry here can hide a whole package or a launch failure.
    // fault-site: rust-owned-doctests.list-packages
    let mut entries = fs::read_dir(root.join("packages"))
        .map_err(io_error)?
        .map(|entry| entry.map(|file| file.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error)?;
    entries.sort();
    for path in entries {
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("json") => {
                let package: PackageDoctests =
                    // fault-site: rust-owned-doctests.run-doctests.read-file
                    serde_json::from_slice(&fs::read(&path).map_err(io_error)?)?;
                packages.push(package);
            }
            // fault-site: rust-owned-doctests.run-doctests.read-to-string
            Some("error") => errors.push(fs::read_to_string(&path).map_err(io_error)?),
            _ => {}
        }
    }
    if !errors.is_empty() {
        return Err(RustTestRunnerError::Context(format!(
            "doctest attribution could not be established: {}",
            errors.join("; ")
        )));
    }
    let any_failed = packages
        .iter()
        .any(|package| package.cases.iter().any(|case| case.status == "failed"));
    // `cargo test` runs doctests only for the selected packages whose library
    // can have them, and runs none, quietly, when no package can: a crate
    // that is only a `cdylib`, as a Worker or a plugin is. `--doc` makes
    // that same case an error, which the command never asked for.
    if exit != 0
        && selection.implicit_doctests
        && packages.is_empty()
        && String::from_utf8_lossy(&output.stderr).contains("no library targets found in package")
    {
        return Ok(Vec::new());
    }
    if exit != 0 && !any_failed {
        // Doctests that do not compile, or rustdoc itself failing, is a build
        // failure, not a test failure.
        return Err(RustTestRunnerError::CargoFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    if exit != 0 {
        *overall_exit = exit;
    }
    // rustdoc's report of each package's doctests, under Cargo's heading for
    // it, as `cargo test` prints them. A failed doctest was one line naming
    // it, with nothing of what it printed.
    let reported = doctest_reports(
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
        &packages,
        crate::rust_test_runner::cargo_quiet(invocation)
            || crate::rust_test_runner::libtest_quiet(invocation),
    );
    // Into memory: the libtest reports go out first, as `cargo test`
    // prints them, and this is written after them.
    crate::rust_libtest_report::write_reports(diagnostics, &reported)
        .expect("writing to memory does not fail");
    let reported = reported
        .iter()
        .map(|announced| announced.report.as_str())
        .collect::<String>();

    let mut results = Vec::new();
    let mut index = 0_usize;
    let snapshot = snapshot_reader(project);
    for package in packages {
        for case in package.cases {
            // rustdoc names a case by its path relative to the package; the
            // manifest is keyed by paths relative to the workspace.
            let path_in_package = case
                .name
                .split_once(" - ")
                .map_or(case.name.as_str(), |(path, _)| path);
            let test_file = relative_source(
                &project.workspace_root,
                &package.manifest_dir.join(path_in_package),
            )
            .unwrap_or_else(|_| path_in_package.replace('\\', "/"));
            if case.status == "failed" && !reported.contains(&case.name) {
                let _ = writeln!(diagnostics, "[supercov] Rust doctest failed: {}", case.name);
            }
            // A case that never ran has no evidence directory; an empty one
            // yields the empty snapshot the report expects.
            let evidence = match &case.evidence {
                Some(directory) => directory.clone(),
                None => {
                    let directory = root.join("none").join(format!("{index:08}"));
                    // fault-site: rust-owned-doctests.run-doctests.create-dir-all
                    fs::create_dir_all(&directory).map_err(io_error)?;
                    directory
                }
            };
            // rustdoc writes the path with the platform's separator; test
            // identities use `/` everywhere, as the libtest path does.
            let name = case.name.replace('\\', "/");
            let attempt_id = format!("{run_id}:doctest:{index:08}");
            let (recorded, references) = snapshot(&evidence, &attempt_id)?;
            results.push((
                RawTestResult {
                    duration_ms: None,
                    span: None,
                    test_id: Some(name.clone()),
                    scope: Some(ExecutionScope {
                        version: 1,
                        run_id: run_id.into(),
                        worker_id: format!("doctest-{index:04}"),
                        test_id: name.clone(),
                        test_key: name.clone(),
                        retry: 0,
                        attempt_id: attempt_id.clone(),
                    }),
                    test: name.clone(),
                    test_file: Some(test_file),
                    title: Some(name),
                    retry: Some(0),
                    status: Some(case.status.clone()),
                    expected_status: Some("passed".into()),
                    flaky: false,
                    provenance: TestProvenance {
                        runner: "rustdoc".into(),
                        kind: "doctest".into(),
                        project: Some(package.package.clone()),
                        source: "supercov-owned-process-per-test".into(),
                        tags: Vec::new(),
                    },
                    role: "test".into(),
                    attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
                    phases: recorded.phases,
                    runtime: vec![recorded.snapshot],
                    browser: Vec::new(),
                    server: Vec::new(),
                },
                references,
            ));
            index += 1;
        }
    }
    Ok(results)
}

/// The rustdoc Cargo would have run: whatever `RUSTDOC` (`configured`)
/// already named, else the one beside the selected toolchain's rustc.
fn real_rustdoc(
    configured: Option<std::ffi::OsString>,
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
) -> Result<PathBuf, RustTestRunnerError> {
    if let Some(configured) = configured {
        return Ok(PathBuf::from(configured));
    }
    rustdoc_in(&rustc_sysroot(project, invocation)?)
}

/// The rustdoc of the toolchain at `sysroot`.
fn rustdoc_in(sysroot: &Path) -> Result<PathBuf, RustTestRunnerError> {
    let rustdoc = sysroot
        .join("bin")
        .join(format!("rustdoc{}", std::env::consts::EXE_SUFFIX));
    if !rustdoc.is_file() {
        return Err(RustTestRunnerError::Launch(format!(
            "the selected toolchain has no rustdoc at {}",
            rustdoc.display()
        )));
    }
    Ok(rustdoc)
}

// ------------------------------------------------------------- the wrapper

/// The arguments Cargo gave rustdoc, taken apart: everything that describes
/// the crate, the harness arguments the user passed after `--`, and any
/// runtool Cargo configured from a target runner.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct RustdocArguments {
    crate_arguments: Vec<String>,
    harness_arguments: Vec<String>,
    test: bool,
}

fn parse_rustdoc_arguments(arguments: &[String]) -> RustdocArguments {
    let mut parsed = RustdocArguments::default();
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        if argument == "--test" {
            parsed.test = true;
            parsed.crate_arguments.push(argument.clone());
        } else if argument == "--test-args"
            || argument == "--test-runtool"
            || argument == "--test-runtool-arg"
        {
            if let Some(value) = arguments.get(index + 1) {
                if argument == "--test-args" {
                    parsed.harness_arguments.push(value.clone());
                }
                index += 1;
            }
        } else if let Some(value) = argument.strip_prefix("--test-args=") {
            parsed.harness_arguments.push(value.to_owned());
        } else if argument.starts_with("--test-runtool") {
            // `--test-runtool=X` / `--test-runtool-arg=X`: replaced below.
        } else {
            parsed.crate_arguments.push(argument.clone());
        }
        index += 1;
    }
    parsed
}

/// libtest's harness arguments, taken apart the way libtest reads them:
/// positional filters, `--skip` patterns, whether `--exact` was given, and
/// everything else passed through unchanged.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct HarnessArguments {
    filters: Vec<String>,
    skips: Vec<String>,
    exact: bool,
    list: bool,
    passthrough: Vec<String>,
    test_threads: Option<usize>,
}

fn parse_harness_arguments(arguments: &[String]) -> HarnessArguments {
    const TAKES_VALUE: &[&str] = &[
        "--skip",
        "--test-threads",
        "--logfile",
        "--format",
        "--color",
        "--shuffle-seed",
        "-Z",
    ];
    let mut parsed = HarnessArguments::default();
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        if let Some(pattern) = argument.strip_prefix("--skip=") {
            parsed.skips.push(pattern.to_owned());
        } else if argument == "--skip" {
            if let Some(pattern) = arguments.get(index + 1) {
                parsed.skips.push(pattern.clone());
                index += 1;
            }
        } else if matches!(argument.as_str(), "-q" | "--quiet") || argument.starts_with("--format=")
        {
            // How results print, not which run: each pass is read by the
            // name libtest prints, and `cargo test -q` would print a dot.
        } else if argument == "--format" {
            index += 1;
        } else if argument == "--exact" {
            parsed.exact = true;
        } else if argument == "--list" {
            parsed.list = true;
        } else if TAKES_VALUE.contains(&argument.as_str()) {
            parsed.passthrough.push(argument.clone());
            if let Some(value) = arguments.get(index + 1) {
                if argument == "--test-threads" {
                    parsed.test_threads = value
                        .parse::<std::num::NonZeroUsize>()
                        .ok()
                        .map(usize::from);
                }
                parsed.passthrough.push(value.clone());
                index += 1;
            }
        } else if argument.starts_with('-') {
            if let Some(value) = argument.strip_prefix("--test-threads=") {
                parsed.test_threads = value
                    .parse::<std::num::NonZeroUsize>()
                    .ok()
                    .map(usize::from);
            }
            parsed.passthrough.push(argument.clone());
        } else {
            parsed.filters.push(argument.clone());
        }
        index += 1;
    }
    parsed
}

impl HarnessArguments {
    /// libtest's selection: a test runs when it matches any filter (all, if
    /// there are none) and no skip; `--exact` compares whole names, otherwise
    /// a filter is a substring.
    fn selects(&self, name: &str) -> bool {
        let matches = |pattern: &String| {
            if self.exact {
                name == pattern
            } else {
                name.contains(pattern.as_str())
            }
        };
        (self.filters.is_empty() || self.filters.iter().any(matches))
            && !self.skips.iter().any(matches)
    }
}

/// rustdoc splits every `--test-args` value on whitespace before handing the
/// pieces to libtest; read them the same way.
fn split_test_args(arguments: &[String]) -> Vec<String> {
    arguments
        .iter()
        .flat_map(|argument| argument.split_whitespace())
        .map(str::to_owned)
        .collect()
}

/// A substring filter for `name` and skips safe for all selected examples:
/// libtest matches filters and skips as substrings, and every piece reaching
/// it is whitespace-free, so a piece of the name is the filter and every
/// unselected doctest it also matches is skipped by a piece of its own all
/// selected names lack. None when some other doctest has no such piece.
pub(crate) fn isolate(
    name: &str,
    names: &[String],
    selected: &[&str],
) -> Option<(String, Vec<String>)> {
    let mut best: Option<(String, Vec<String>)> = None;
    for token in name.split_whitespace() {
        let mut skips = Vec::new();
        let mut isolated = true;
        for other in names
            .iter()
            .filter(|other| !selected.contains(&other.as_str()) && other.contains(token))
        {
            match other
                .split_whitespace()
                .find(|piece| selected.iter().all(|n| !n.contains(piece)))
            {
                Some(piece) => skips.push(piece.to_owned()),
                None => {
                    isolated = false;
                    break;
                }
            }
        }
        if !isolated {
            continue;
        }
        skips.sort();
        skips.dedup();
        if best
            .as_ref()
            .is_none_or(|(_, current)| skips.len() < current.len())
        {
            best = Some((token.to_owned(), skips));
        }
    }
    best
}

/// Whether the user's harness arguments let a batch run one doctest at a
/// time and print each name as it starts it: not with their own thread
/// count, and not with output shown as it is written, which would come
/// between a name and its result.
fn batches_allowed(passthrough: &[String]) -> bool {
    !passthrough.iter().any(|argument| {
        argument.starts_with("--test-threads")
            || matches!(
                argument.as_str(),
                "--nocapture" | "--no-capture" | "--show-output"
            )
    })
}

/// The selected doctests grouped by the file that holds them, `(file,
/// names)`, for each file whose name is a filter that selects exactly
/// them and that holds more than one; and every other selected doctest,
/// alone. A batch runs its doctests one at a time, so while fewer passes
/// than `workers` would run, the largest batch is run as single doctests
/// instead: reading the crate again costs far less than compiling and
/// running a doctest, and a package with few doctests is otherwise left on
/// one worker.
fn file_batches(
    selected: &[String],
    all: &[String],
    allowed: bool,
    workers: usize,
) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let mut by_file = BTreeMap::<&str, Vec<String>>::new();
    for name in selected {
        let file = name
            .split_once(" - ")
            .map_or(name.as_str(), |(file, _)| file);
        by_file.entry(file).or_default().push(name.clone());
    }
    let mut batches = Vec::new();
    let mut singles = Vec::new();
    for (file, names) in by_file {
        let filter_selects_them = !file.contains(char::is_whitespace)
            && all.iter().filter(|name| name.contains(file)).count() == names.len();
        if allowed && names.len() > 1 && filter_selects_them {
            batches.push((file.to_owned(), names));
        } else {
            singles.extend(names);
        }
    }
    batches.sort_by_key(|(_, names)| names.len());
    while batches.len() + singles.len() < workers
        && let Some((_, names)) = batches.last()
        && names
            .iter()
            .all(|name| isolate(name, all, &[name]).is_some())
    {
        let (_, names) = batches.pop().expect("a batch was just read");
        singles.extend(names);
    }
    (batches, singles)
}

type DoctestPlan = (Vec<String>, Vec<String>);

/// Split a full run by line suffix. Ten groups can leave a worker with
/// three common digits while others get just two. Split each digit again
/// unless a single-digit line needs the short suffix. The actual filters
/// must still select every example exactly once.
fn package_batches(
    names: &[String],
    passthrough: &[String],
    workers: usize,
) -> Option<Vec<DoctestPlan>> {
    let parts = workers.min(names.len() / 8).min(10);
    if parts < 2 {
        return None;
    }
    let mut digits = Vec::new();
    for last in 0..10 {
        let short = format!("{last})");
        let single = format!(" {short}");
        if names.iter().any(|name| name.ends_with(&single)) {
            digits.push(short);
        } else {
            digits.extend((0..10).map(|tens| format!("{tens}{short}")));
        }
    }
    let mut digits = digits
        .into_iter()
        .filter_map(|skip| {
            let count = names.iter().filter(|name| name.ends_with(&skip)).count();
            (count > 0).then_some((skip, count))
        })
        .collect::<Vec<_>>();
    digits.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let mut sizes = vec![0; parts];
    let assignments = digits
        .into_iter()
        .map(|(skip, count)| {
            let least = (0..parts)
                .min_by_key(|&index| sizes[index])
                .expect("two or more workers");
            sizes[least] += count;
            (skip, least)
        })
        .collect::<Vec<_>>();
    // Check precisely the arguments we'll pass to rustdoc, using the
    // same selection as the user's filters.
    let plans = (0..parts)
        .map(|worker| {
            let mut args = passthrough.to_vec();
            args.extend(["--test-threads".to_owned(), "1".to_owned()]);
            args.extend(
                assignments
                    .iter()
                    .filter(|(_, owner)| *owner != worker)
                    .flat_map(|(skip, _)| ["--skip".to_owned(), skip.clone()]),
            );
            let harness = parse_harness_arguments(&args);
            let selected = names
                .iter()
                .filter(|name| harness.selects(name))
                .cloned()
                .collect::<Vec<_>>();
            (selected, args)
        })
        .collect::<Vec<_>>();
    if plans.iter().any(|(group, _)| group.len() < 2) {
        return None;
    }
    let mut expected = names.iter().collect::<Vec<_>>();
    let mut actual = plans
        .iter()
        .flat_map(|(group, _)| group)
        .collect::<Vec<_>>();
    expected.sort_unstable();
    actual.sort_unstable();
    (expected == actual).then_some(plans)
}

/// The doctest a pass printed `test NAME ... ` for and no result yet: the
/// one running, when one runs at a time.
fn started_doctest(text: &str) -> Option<String> {
    text.rsplit('\n')
        .next()
        .and_then(|line| line.strip_prefix("test "))
        .and_then(|rest| rest.strip_suffix(" ... "))
        .map(|name| without_test_mode(name).to_owned())
}

/// A serial harness flushes the name before starting the runtool, then
/// waits for it. Give the runtool a separate reader of that output. The
/// parent used to poll a directory every millisecond and copy the whole
/// output each time to answer a request for the name.
fn run_batched(command: &mut Command, path: &Path) -> Result<Output, RustTestRunnerError> {
    // fault-site: rust-owned-doctests.run-batched.open
    let stdout = fs::open_with(fs::OpenOptions::new().write(true).create_new(true), path)
        .map_err(io_error)?;
    let mut output = command
        .env(BATCH_OUTPUT_ENV, path)
        .stdout(stdout)
        // fault-site: rust-owned-doctests.run-batched.launch
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    // fault-site: rust-owned-doctests.run-batched.read
    output.stdout = fs::read(path).map_err(io_error)?;
    Ok(output)
}

fn batch_name(path: &Path) -> Result<String, RustTestRunnerError> {
    // fault-site: rust-owned-doctests.batch-name.read
    let bytes = fs::read(path).map_err(io_error)?;
    started_doctest(&String::from_utf8_lossy(&bytes)).ok_or_else(|| {
        RustTestRunnerError::Context("the serial harness did not name the active doctest".into())
    })
}

/// A package with several batches launches one process per runnable
/// example. Write the small standalone runtool once for all its workers.
#[cfg(unix)]
fn batch_launcher(package: &Path) -> Result<PathBuf, RustTestRunnerError> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = package.join("doctest-launcher");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o700);
    // fault-site: rust-owned-doctests.launcher-open
    let mut file = fs::open_with(&options, &path).map_err(io_error)?;
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/doctest-launcher"));
    // fault-site: rust-owned-doctests.launcher-write
    fs::write_all(&mut file, bytes).map_err(io_error)?;
    Ok(path)
}

/// The lines libtest prints for each test, as `(name, status)`.
pub(crate) fn harness_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("test ")?;
            let (name, outcome) = rest.rsplit_once(" ... ")?;
            // libtest appends the test mode to `no_run`, `compile_fail` and
            // `should_panic` doctests when it prints them; the listing names
            // them plainly.
            let name = without_test_mode(name);
            let status = if outcome.starts_with("ok") {
                "passed"
            } else if outcome.starts_with("FAILED") {
                "failed"
            } else if outcome.starts_with("ignored") {
                "skipped"
            } else {
                return None;
            };
            Some((name.to_owned(), status.to_owned()))
        })
        .collect()
}

/// What a quiet merged harness reported, named from what Supercov knows.
///
/// `cargo test -q` makes libtest print a dot per case and no name, and a
/// merged harness has its arguments compiled in, so it cannot be asked for
/// them instead. A case that ran is named by its child's index in the
/// harness's order; one that failed is named in the `failures:` list the
/// summary still prints; one that spawned nothing is skipped if its fence
/// says `ignore` and compiled (`no_run`, `compile_fail`) otherwise. None at
/// all unless the counts that come out are the counts the harness printed.
fn quiet_cases(
    text: &str,
    order: &[String],
    selected: &BTreeSet<String>,
    ran: &BTreeSet<usize>,
    manifest_dir: &Path,
) -> Option<Vec<(String, String)>> {
    let summary = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("test result: "))?;
    let count = |label: &str| -> Option<usize> {
        summary
            .split([';', '.'])
            .find_map(|part| part.trim().strip_suffix(label)?.trim().parse().ok())
    };
    let (passed, failed, ignored) = (count("passed")?, count("failed")?, count("ignored")?);
    let failures = text
        .rsplit_once("\nfailures:\n")
        .map(|(_, rest)| {
            rest.lines()
                .skip_while(|line| line.trim().is_empty())
                .take_while(|line| line.starts_with("    "))
                .map(|line| without_test_mode(line.trim()).to_owned())
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let cases = order
        .iter()
        .enumerate()
        .filter(|(_, name)| selected.contains(*name))
        .map(|(index, name)| {
            let status = if failures.contains(name) {
                "failed"
            } else if ran.contains(&index) || !fence_says_ignore(name, manifest_dir) {
                "passed"
            } else {
                "skipped"
            };
            (name.clone(), status.to_owned())
        })
        .collect::<Vec<_>>();
    let tally = |status: &str| cases.iter().filter(|(_, case)| case == status).count();
    (tally("passed") == passed && tally("failed") == failed && tally("skipped") == ignored)
        .then_some(cases)
}

/// Whether the fence a doctest is named for (`src/lib.rs - f (line 12)`)
/// marks it `ignore`.
fn fence_says_ignore(name: &str, manifest_dir: &Path) -> bool {
    let Some((file, rest)) = name.split_once(" - ") else {
        return false;
    };
    let Some(line) = rest
        .rsplit_once("(line ")
        .and_then(|(_, number)| number.strip_suffix(')'))
        .and_then(|number| number.parse::<usize>().ok())
    else {
        return false;
    };
    fs::read_to_string(manifest_dir.join(file))
        .ok()
        .and_then(|source| {
            source
                .lines()
                .nth(line.saturating_sub(1))
                .map(str::to_owned)
        })
        .and_then(|fence| {
            fence
                .split_once("```")
                .map(|(_, attributes)| attributes.to_owned())
        })
        .is_some_and(|attributes| {
            attributes
                .split(|c: char| c == ',' || c.is_whitespace())
                .any(|attribute| attribute == "ignore" || attribute.starts_with("ignore-"))
        })
}

/// A case's name without the mode libtest appends when it prints one.
fn without_test_mode(name: &str) -> &str {
    name.strip_suffix(" - compile fail")
        .or_else(|| name.strip_suffix(" - compile"))
        .or_else(|| name.strip_suffix(" - should panic"))
        .unwrap_or(name)
}

/// The names `--list --format terse` prints.
pub(crate) fn listed_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .map(str::to_owned)
        .collect()
}

#[track_caller]
fn next_sequence(directory: &Path, prefix: &str) -> Result<usize, RustTestRunnerError> {
    fs::create_dir_all(directory).map_err(io_error)?;
    // Claims are consecutive and never removed during the run. Locate
    // the end of that prefix without trying to create every earlier file
    // for every case. Only exclusive creation below assigns a number, so
    // simultaneous workers can use the same starting hint.
    let marker = |candidate: usize| directory.join(format!("{prefix}{candidate:08}.claim"));
    let mut start = 0;
    let mut step = 1;
    while marker(step - 1).exists() {
        start = step;
        step *= 2;
    }
    step = start;
    while step > 1 {
        step /= 2;
        if marker(start + step - 1).exists() {
            start += step;
        }
    }
    (start..)
        .find_map(|candidate| {
            let marker = marker(candidate);
            match fs::open_with(fs::OpenOptions::new().write(true).create_new(true), &marker) {
                Ok(_) => Some(Ok(candidate)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(io_error(error))),
            }
        })
        .expect("claims are tried until one is made or fails")
}

fn relay(output: &Output) {
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let _ = stdout.write_all(&output.stdout);
    let _ = stderr.write_all(&output.stderr);
    let _ = stdout.flush();
    let _ = stderr.flush();
}

/// This program standing in for rustdoc during `cargo test --doc`, its
/// results under `root` (see [`rustdoc_wrapper_root`]).
pub fn rustdoc_wrapper(root: PathBuf, arguments: Vec<String>) -> i32 {
    match rustdoc_wrapper_inner(root, &arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("[supercov] {error}");
            101
        }
    }
}

fn rustdoc_wrapper_inner(root: PathBuf, arguments: &[String]) -> Result<i32, RustTestRunnerError> {
    let real = PathBuf::from(std::env::var_os(REAL_RUSTDOC_ENV).ok_or_else(|| {
        RustTestRunnerError::Context("the doctest wrapper does not know the real rustdoc".into())
    })?);
    let program = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(io_error)?;
    let parsed = parse_rustdoc_arguments(arguments);
    let harness_arguments = split_test_args(&parsed.harness_arguments);
    let harness = parse_harness_arguments(&harness_arguments);
    // Anything but a doctest run -- or the user asking for a listing -- is
    // rustdoc's business alone.
    if !parsed.test || harness.list {
        let status = Command::new(&real)
            .args(arguments)
            .env_remove(WRAPPER_ROOT_ENV)
            .env_remove(REAL_RUSTDOC_ENV)
            .env_remove(RECORDER_ENV)
            .launch_status()
            .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
        return Ok(status.code().unwrap_or(1));
    }

    let package = std::env::var("CARGO_PKG_NAME").unwrap_or_else(|_| "package".into());
    // Canonical, as the workspace root it is placed under is: on Windows
    // Cargo's spelling (no `\\?\`, a temporary directory's short name) is
    // not, and a doctest's file read relative to its package then.
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .map(|directory| fs::canonicalize(&directory).unwrap_or(directory))
        .unwrap_or_default();
    let sequence = next_sequence(&root.join("packages"), "")?;
    let package_dir = root.join("packages").join(format!("{sequence:08}"));
    fs::create_dir_all(package_dir.join("invocations")).map_err(io_error)?;

    // Even a package without a merged harness has an empty listing
    // directory. A failed read must never classify its examples as standalone.
    // fault-site: rust-owned-doctests.create-listing
    fs::create_dir_all(package_dir.join("listed")).map_err(io_error)?;

    let command_for =
        |tool: &Path, harness_arguments: &[String], mode: &str, environment: &[(&str, &str)]| {
            let mut command = Command::new(&real);
            command
                .args(&parsed.crate_arguments)
                .env_remove(WRAPPER_ROOT_ENV)
                .env_remove(REAL_RUSTDOC_ENV)
                .env_remove(RECORDER_ENV);
            if let Some(dir) = std::env::var_os(RECORDER_ENV).filter(|dir| !dir.is_empty()) {
                command.args(crate::rust_runtime::collector_flags(Path::new(&dir)));
            }
            for argument in harness_arguments {
                command.args(["--test-args", argument]);
            }
            command
                .arg("--test-runtool")
                .arg(tool)
                .args(["--test-runtool-arg", RUNTOOL_MODE_ARGUMENT])
                .args(["--test-runtool-arg", &package_dir.to_string_lossy()])
                .args(["--test-runtool-arg", mode]);
            for (key, value) in environment {
                command.env(key, value);
            }
            command
        };
    let rustdoc = |harness_arguments: &[String], mode: &str, environment: &[(&str, &str)]| {
        command_for(&program, harness_arguments, mode, environment)
            // fault-site: rust-owned-doctests.rustdoc-wrapper-inner.launch-output
            .launch_output()
            .map_err(|error| RustTestRunnerError::Launch(error.to_string()))
    };

    // List pass: every doctest of the package, unfiltered, so a merged
    // harness index maps to its name. rustdoc lists the cases it would run
    // standalone; a merged harness lists its own through the runtool. The
    // user's harness arguments stay out of it: the listing must be complete.
    let listing = rustdoc(
        &["--list".into(), "--format".into(), "terse".into()],
        "list",
        &[],
    )?;
    if !listing.status.success() {
        relay(&listing);
        return Ok(listing.status.code().unwrap_or(1));
    }
    let all_names = listed_names(&String::from_utf8_lossy(&listing.stdout));
    let merged_listed = read_listed_names(&package_dir)?;
    let merged_set = merged_listed.iter().cloned().collect::<BTreeSet<_>>();
    let mut merged_sorted = merged_listed.clone();
    merged_sorted.sort();
    merged_sorted.dedup();
    let standalone = all_names
        .iter()
        .filter(|name| !merged_set.contains(*name))
        .cloned()
        .collect::<Vec<_>>();

    let mut cases = Vec::new();
    let mut exit_code = 0;

    // Merged pass: one rustdoc invocation with the user's own harness
    // arguments, so libtest selects exactly what it would have; each case
    // runs in a child of its own and is attributed by its index.
    // `cargo test -- --ignored` failed outright on a package with a doctest:
    // "the pass for doctest … ran 0 doctest(s) instead of that one alone".
    let only_ignored = harness
        .passthrough
        .iter()
        .any(|argument| argument == "--ignored");
    let selected_merged = merged_sorted
        .iter()
        .filter(|name| harness.selects(name))
        .cloned()
        .collect::<BTreeSet<_>>();
    if !selected_merged.is_empty() {
        fs::write(
            package_dir.join("merged-order.json"),
            serde_json::to_vec(&merged_sorted).expect("plain data serializes"),
        )
        .map_err(io_error)?;
        // What a quiet harness leaves unnamed is named from these.
        fs::write(
            package_dir.join("merged-selected.json"),
            serde_json::to_vec(&selected_merged).expect("plain data serializes"),
        )
        .map_err(io_error)?;
        fs::write(
            package_dir.join("manifest-dir"),
            manifest_dir.to_string_lossy().as_bytes(),
        )
        .map_err(io_error)?;
        let output = rustdoc(&harness_arguments, "merged", &[])?;
        relay(&output);
        if !output.status.success() {
            exit_code = output.status.code().unwrap_or(1);
        }
        let mut reported = BTreeSet::new();
        // The merged harness's cases, from each record the pass left: the
        // listing's comes first, and names none.
        let merged = read_invocations(&package_dir)?
            .into_iter()
            .flat_map(|(_, invocation)| match invocation {
                Invocation::Merged { cases } => cases,
                _ => Vec::new(),
            });
        for case in merged {
            if !merged_set.contains(&case.name) {
                return fail_package(
                    &package_dir,
                    format!(
                        "the merged doctest harness reported a case the listing lacks: {}",
                        case.name
                    ),
                );
            }
            if !reported.insert(case.name.clone()) {
                return fail_package(
                    &package_dir,
                    format!("doctest {} was reported more than once", case.name),
                );
            }
            cases.push(DoctestCase {
                name: case.name,
                status: case.status,
                evidence: case.evidence,
            });
        }
        // libtest's selection and the wrapper's reading of it must agree, or
        // a doctest could run unattributed; when they differ, say so.
        let agrees = if only_ignored {
            reported.is_subset(&selected_merged)
        } else {
            reported == selected_merged
        };
        if !agrees && output.status.success() {
            let difference = selected_merged
                .symmetric_difference(&reported)
                .cloned()
                .collect::<Vec<_>>();
            // fault-site: rust-owned-doctests.rustdoc-wrapper-inner.fail-package
            return fail_package(
                &package_dir,
                format!(
                    "the merged doctest harness ran a different selection than its arguments \
                     describe: {}",
                    difference.join(", ")
                ),
            );
        }
    }

    // Standalone passes, in parallel. Each batch runs serially in one
    // rustdoc, each doctest named by the
    // line libtest prints as it starts it (`run_batched`): the crate is read
    // once per batch. Any other doctest has a
    // rustdoc of its own, isolated with a substring filter and skips
    // (rustdoc splits harness arguments on whitespace, so the name itself
    // can never be a filter) and named in the runtool's environment.
    let selected_standalone = standalone
        .iter()
        .filter(|name| harness.selects(name))
        .cloned()
        .collect::<Vec<_>>();
    let batching = !only_ignored && merged_set.is_empty() && batches_allowed(&harness.passthrough);
    let parallelism = crate::rust_test_runner::libtest_parallelism(harness.test_threads);
    let shared = (batching && selected_standalone.len() == all_names.len())
        .then(|| package_batches(&all_names, &harness.passthrough, parallelism))
        .flatten();
    #[cfg(unix)]
    let launcher = match &shared {
        Some(_) => batch_launcher(&package_dir)?,
        None => program.clone(),
    };
    #[cfg(not(unix))]
    let launcher = program.clone();
    let (mut plans, singles) = if let Some(plans) = shared {
        (plans, Vec::new())
    } else {
        let (batches, singles) =
            file_batches(&selected_standalone, &all_names, batching, parallelism);
        let plans = batches
            .into_iter()
            .map(|(file, names)| {
                let mut arguments = harness.passthrough.clone();
                arguments.extend([file, "--test-threads".to_owned(), "1".to_owned()]);
                (names, arguments)
            })
            .collect::<Vec<_>>();
        (plans, singles)
    };
    for name in &singles {
        let Some((filter, skips)) = isolate(name, &all_names, &[name]) else {
            return fail_package(
                &package_dir,
                format!("doctest {name} cannot be told apart from another doctest by a filter"),
            );
        };
        let mut arguments = harness.passthrough.clone();
        arguments.push(filter);
        for skip in skips {
            arguments.push("--skip".to_owned());
            arguments.push(skip);
        }
        plans.push((vec![name.clone()], arguments));
    }
    // Each batch runs serially. Start the largest batches first so a long
    // batch is less likely to leave other workers idle at the end. Results
    // are still sorted by test name before they are reported.
    if parallelism == 1 {
        // File batches and individual names came from separate lists.
        // Restore libtest order when a single worker has both kinds.
        plans.sort_by(|(left, _), (right, _)| left.cmp(right));
    } else {
        plans.sort_by_key(|(names, _)| std::cmp::Reverse(names.len()));
    }
    let outputs = Mutex::new(Vec::<(Vec<String>, Output)>::new());
    let next = AtomicUsize::new(0);
    let workers = parallelism.min(plans.len().max(1));
    let launch_error = Mutex::new(None::<RustTestRunnerError>);
    std::thread::scope(|scope| {
        (0..workers).for_each(|_| {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((names, arguments)) = plans.get(index) else {
                        break;
                    };
                    let ran = if let [name] = names.as_slice() {
                        rustdoc(arguments, "named", &[(NAME_ENV, name)])
                    } else {
                        let path = package_dir.join(format!("batch-{index:08}.stdout"));
                        run_batched(
                            &mut command_for(&launcher, arguments, "batched", &[]),
                            &path,
                        )
                    };
                    match ran {
                        Ok(output) => outputs
                            .lock()
                            .expect("doctest outputs lock")
                            .push((names.clone(), output)),
                        Err(error) => {
                            *launch_error.lock().expect("doctest error lock") = Some(error);
                        }
                    }
                }
            });
        });
    });
    if let Some(error) = launch_error.into_inner().expect("doctest error lock") {
        return Err(error);
    }
    let mut outputs = outputs.into_inner().expect("doctest outputs lock");
    outputs.sort_by(|left, right| left.0.cmp(&right.0));
    let mut standalone_evidence = BTreeMap::new();
    for (_, invocation) in read_invocations(&package_dir)? {
        if let Invocation::Standalone { name, evidence, .. } = invocation
            && standalone_evidence.insert(name.clone(), evidence).is_some()
        {
            return fail_package(&package_dir, format!("doctest {name} ran more than once"));
        }
    }
    for (names, output) in &outputs {
        let text = String::from_utf8_lossy(&output.stdout);
        let lines = harness_lines(&text);
        // Under `--ignored` libtest leaves out every doctest that is not
        // ignored, which no listing tells apart: its pass ran none, and the
        // doctest was not asked for.
        if only_ignored && lines.is_empty() && output.status.success() {
            continue;
        }
        relay(output);
        if !output.status.success() {
            exit_code = output.status.code().unwrap_or(1);
        }
        // A batch must have run each of its doctests once and nothing else.
        let [name] = names.as_slice() else {
            let mut expected = names.clone();
            expected.sort();
            let mut ran = lines
                .iter()
                .map(|(printed, _)| printed.clone())
                .collect::<Vec<_>>();
            ran.sort();
            if ran != expected {
                return fail_package(
                    &package_dir,
                    format!(
                        "the pass for {} doctest(s) of one file ran {} instead: {}",
                        expected.len(),
                        ran.len(),
                        ran.join(", ")
                    ),
                );
            }
            // Two doctests at least: one alone is run as a single, below.
            cases.extend(lines.into_iter().map(|(name, status)| DoctestCase {
                evidence: standalone_evidence.remove(&name),
                name,
                status,
            }));
            continue;
        };
        // The pass must have run this doctest and nothing else; the filter
        // is a substring, so check rather than trust.
        let [(printed, status)] = lines.as_slice() else {
            let ran = lines
                .iter()
                .map(|(printed, _)| printed.as_str())
                .collect::<Vec<_>>();
            return fail_package(
                &package_dir,
                format!(
                    "the pass for doctest {name} ran {} doctest(s) instead of that one alone: {}",
                    ran.len(),
                    ran.join(", ")
                ),
            );
        };
        if printed != name {
            return fail_package(
                &package_dir,
                format!("the pass for doctest {name} ran {printed} instead"),
            );
        }
        cases.push(DoctestCase {
            evidence: standalone_evidence.remove(name),
            name: name.clone(),
            status: status.clone(),
        });
    }
    if let Some((name, _)) = standalone_evidence.into_iter().next() {
        return fail_package(
            &package_dir,
            format!("a doctest ran that no pass selected: {name}"),
        );
    }

    cases.sort_by(|left, right| left.name.cmp(&right.name));
    let record = PackageDoctests {
        package,
        manifest_dir,
        cases,
        listed: all_names.len(),
        exit_code,
    };
    fs::write(
        root.join("packages").join(format!("{sequence:08}.json")),
        serde_json::to_vec(&record).expect("plain data serializes"),
    )
    .map_err(io_error)?;
    Ok(exit_code)
}

#[track_caller]
fn fail_package(package_dir: &Path, reason: String) -> Result<i32, RustTestRunnerError> {
    let error_path = package_dir.parent().unwrap_or(package_dir).join(format!(
        "{}.error",
        package_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("package")
    ));
    fs::write(&error_path, &reason).map_err(io_error)?;
    eprintln!("[supercov] {reason}");
    Ok(101)
}

fn read_invocations(package_dir: &Path) -> Result<Vec<(usize, Invocation)>, RustTestRunnerError> {
    let directory = package_dir.join("invocations");
    let mut records = Vec::new();
    // The wrapper creates this directory before any pass. A missing or
    // unreadable record must never look like an example that did not run.
    // fault-site: rust-owned-doctests.list-invocations
    let entries = fs::read_dir(&directory).map_err(io_error)?;
    for entry in entries {
        let path = entry.map_err(io_error)?.path();
        #[cfg(unix)]
        if path.extension().is_some_and(|ext| ext == "batch") {
            let name = batch_name(&path.join("start"))?;
            let evidence = path.join("evidence");
            records.push((records.len(), Invocation::Standalone { name, evidence }));
            continue;
        }
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let index = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<usize>().ok())
                .unwrap_or(usize::MAX);
            let invocation: Invocation =
                // fault-site: rust-owned-doctests.read-invocations
                serde_json::from_slice(&fs::read(&path).map_err(io_error)?)?;
            records.push((index, invocation));
        }
    }
    records.sort_by_key(|(index, _)| *index);
    Ok(records)
}

fn read_listed_names(package_dir: &Path) -> Result<Vec<String>, RustTestRunnerError> {
    let directory = package_dir.join("listed");
    let mut names = Vec::new();
    // fault-site: rust-owned-doctests.list-harnesses
    let entries = fs::read_dir(&directory).map_err(io_error)?;
    for entry in entries {
        let entry = entry.map_err(io_error)?;
        names.extend(listed_names(
            &fs::read_to_string(entry.path()).map_err(io_error)?,
        ));
    }
    Ok(names)
}

// ------------------------------------------------------------- the runtool

/// This program as rustdoc's `--test-runtool`: `__doctest-runner <package
/// dir> <mode> <binary>`, where the mode says which pass is running.
pub fn doctest_runtool(arguments: Vec<String>) -> i32 {
    match doctest_runtool_inner(&arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("[supercov] {error}");
            101
        }
    }
}

/// A runtool invocation's record, written where it is asked for.
#[track_caller]
fn write_record(path: &Path, record: &Invocation) -> Result<(), RustTestRunnerError> {
    fs::write(
        path,
        serde_json::to_vec(record).expect("plain data serializes"),
    )
    .map_err(io_error)
}

fn doctest_runtool_inner(arguments: &[String]) -> Result<i32, RustTestRunnerError> {
    let [package_dir, mode, binary, ..] = arguments else {
        return Err(RustTestRunnerError::UnsupportedCommand(
            "the doctest runtool needs a package directory, a mode and a binary".into(),
        ));
    };
    let package_dir = PathBuf::from(package_dir);
    let binary = PathBuf::from(binary);
    // fault-site: rust-owned-doctests.doctest-runtool-inner.next-sequence
    let index = next_sequence(&package_dir.join("invocations"), "")?;
    let directory = package_dir.join("invocations").join(format!("{index:08}"));
    fs::create_dir_all(&directory).map_err(io_error)?;
    let record_path = package_dir
        .join("invocations")
        .join(format!("{index:08}.json"));

    match mode.as_str() {
        "list" => {
            // A merged harness lists its cases; a standalone binary would run
            // its doctest, but the list pass never reaches one: rustdoc lists
            // standalone cases itself and does not invoke the runtool.
            let output = Command::new(&binary)
                // fault-site: rust-owned-doctests.doctest-runtool-inner.launch-output-1
                .launch_output()
                .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
            let text = String::from_utf8_lossy(&output.stdout);
            if !listed_names(&text).is_empty() {
                let listed = package_dir.join("listed");
                fs::create_dir_all(&listed).map_err(io_error)?;
                fs::write(listed.join(format!("{index:08}.txt")), text.as_bytes())
                    .map_err(io_error)?;
            }
            write_record(&record_path, &Invocation::Listed)?;
            relay(&output);
            Ok(output.status.code().unwrap_or(1))
        }
        "merged" => {
            let program = std::env::current_exe()
                .and_then(fs::canonicalize)
                .map_err(io_error)?;
            let children = directory.join("children");
            // fault-site: rust-owned-doctests.doctest-runtool-inner.create-dir-all
            fs::create_dir_all(&children).map_err(io_error)?;
            let output = Command::new(&binary)
                .env(RUSTDOC_BIN_PATH_ENV, &program)
                .env(CHILD_DIR_ENV, &children)
                .env(CHILD_BINARY_ENV, &binary)
                // fault-site: rust-owned-doctests.doctest-runtool-inner.launch-output-2
                .launch_output()
                .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
            let text = String::from_utf8_lossy(&output.stdout);
            let lines = harness_lines(&text);
            // rustdoc built the harness from doctests sorted by name, so a
            // child's index is its position in that order; the order itself
            // was written by the wrapper from the list pass.
            let order: Vec<String> = serde_json::from_slice(
                // fault-site: rust-owned-doctests.doctest-runtool-inner.read-1
                &fs::read(package_dir.join("merged-order.json")).map_err(io_error)?,
            )?;
            let mut by_index = BTreeMap::new();
            // The harness can legitimately spawn no children. Only an
            // intact directory tells us that none ran.
            // fault-site: rust-owned-doctests.list-children
            let entries = fs::read_dir(&children).map_err(io_error)?;
            for entry in entries {
                let path = entry.map_err(io_error)?.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "json")
                {
                    let child: ChildRecord =
                        // fault-site: rust-owned-doctests.doctest-runtool-inner.read-2
                        serde_json::from_slice(&fs::read(&path).map_err(io_error)?)?;
                    by_index.insert(child.index, child);
                }
            }
            let lines = if lines.is_empty() {
                let selected: BTreeSet<String> = serde_json::from_slice(
                    &fs::read(package_dir.join("merged-selected.json")).map_err(io_error)?,
                )?;
                let manifest_dir = PathBuf::from(
                    fs::read_to_string(package_dir.join("manifest-dir")).map_err(io_error)?,
                );
                let ran = by_index.keys().copied().collect::<BTreeSet<_>>();
                quiet_cases(&text, &order, &selected, &ran, &manifest_dir).unwrap_or_default()
            } else {
                lines
            };
            let mut cases = Vec::new();
            for (name, status) in lines {
                let position = order.iter().position(|candidate| candidate == &name);
                let evidence = position
                    .and_then(|position| by_index.remove(&position))
                    .map(|child| child.evidence);
                cases.push(MergedCase {
                    name,
                    status,
                    evidence,
                });
            }
            if let Some((index, _)) = by_index.into_iter().next() {
                return Err(RustTestRunnerError::Context(format!(
                    "merged doctest child {index} ran for a case the harness did not report"
                )));
            }
            // fault-site: rust-owned-doctests.doctest-runtool-inner.write-record-1
            write_record(&record_path, &Invocation::Merged { cases })?;
            relay(&output);
            Ok(output.status.code().unwrap_or(1))
        }
        "named" | "batched" => {
            // Read the name before the binary runs, while the harness
            // is waiting for this invocation.
            let evidence = directory.join("evidence");
            fs::create_dir_all(&evidence).map_err(io_error)?;
            let mut command = Command::new(&binary);
            command
                .stdin(std::process::Stdio::null())
                .envs(instrumented_stack_environment())
                .envs(evidence_environment(probe_token(), &evidence)?);
            if mode == "batched" {
                // A batch never includes a merged harness. Rustdoc captures
                // the binary's output and status itself. In particular its
                // text is the test's own, even if it says "running 0 tests".
                let output = std::env::var_os(BATCH_OUTPUT_ENV).unwrap_or_default();
                let name = batch_name(Path::new(&output))?;
                // fault-site: rust-owned-doctests.doctest-runtool-inner.write-batch-record
                write_record(&record_path, &Invocation::Standalone { name, evidence })?;
                #[cfg(unix)]
                let error = std::os::unix::process::CommandExt::exec(&mut command);
                #[cfg(not(unix))]
                let error = match command.launch_status() {
                    Ok(status) => return Ok(status.code().unwrap_or(1)),
                    Err(error) => error,
                };
                // A failed launch must also fail a should_panic example.
                return fail_package(
                    &package_dir,
                    format!("could not launch {}: {error}", binary.display()),
                );
            }
            let output = command
                // fault-site: rust-owned-doctests.doctest-runtool-inner.launch-output-3
                .launch_output()
                .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
            let text = String::from_utf8_lossy(&output.stdout);
            let exit = output.status.code().unwrap_or(1);
            // A merged harness that the per-name filter matched nothing in
            // announces itself; anything else is the named doctest.
            if text.contains("running 0 tests") {
                // fault-site: rust-owned-doctests.doctest-runtool-inner.write-record-2
                write_record(&record_path, &Invocation::EmptyHarness)?;
            } else {
                let name = std::env::var(NAME_ENV).map_err(|_| {
                    RustTestRunnerError::Context(
                        "a per-name doctest pass did not name its doctest".into(),
                    )
                })?;
                write_record(&record_path, &Invocation::Standalone { name, evidence })?;
            }
            relay(&output);
            Ok(exit)
        }
        other => Err(RustTestRunnerError::UnsupportedCommand(format!(
            "unknown doctest runtool mode {other}"
        ))),
    }
}

// --------------------------------------------------------------- the child

/// A doctest's evidence directory, for the instrumentation the run that
/// started rustdoc named (see `rust_runtime::evidence_environment`).
/// `token` is the one this process was given, if any.
fn evidence_environment(
    token: Option<String>,
    evidence: &Path,
) -> Result<[(String, PathBuf); 2], RustTestRunnerError> {
    let token = token.ok_or_else(|| {
        RustTestRunnerError::Context("the doctest runner has no instrumentation token".into())
    })?;
    Ok(crate::rust_runtime::evidence_environment(&token, evidence))
}

fn probe_token() -> Option<String> {
    std::env::var(crate::rust_runtime::PROBE_TOKEN_ENV).ok()
}

/// The child of a merged harness, its records under `children` (see
/// [`doctest_child_directory`]).
pub fn doctest_child(children: PathBuf) -> i32 {
    let case = ChildCase::from_variables(|name| std::env::var_os(name));
    match case.and_then(|case| doctest_child_inner(children, case)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("[supercov] {error}");
            101
        }
    }
}

/// What a merged harness's child is told through its environment.
struct ChildCase {
    index: usize,
    binary: PathBuf,
    token: String,
}

impl ChildCase {
    /// The case `variable` names, or what it is missing.
    fn from_variables(
        variable: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, RustTestRunnerError> {
        let missing = |what: &str| RustTestRunnerError::Context(format!("the doctest {what}"));
        let index = variable(RUSTDOC_RUN_NB_TEST_ENV)
            .and_then(|value| value.to_str()?.parse::<usize>().ok())
            .ok_or_else(|| missing("child has no case index"))?;
        let binary =
            variable(CHILD_BINARY_ENV).ok_or_else(|| missing("child has no harness binary"))?;
        let token = variable(crate::rust_runtime::PROBE_TOKEN_ENV)
            .and_then(|value| value.into_string().ok())
            .ok_or_else(|| missing("runner has no instrumentation token"))?;
        Ok(Self {
            index,
            binary: binary.into(),
            token,
        })
    }
}

/// This program as the child a merged harness spawns for one case: run the
/// harness binary in rustdoc's single-case mode under this case's own
/// evidence directory, record how it went, and exit as it exited.
fn doctest_child_inner(children: PathBuf, case: ChildCase) -> Result<i32, RustTestRunnerError> {
    let ChildCase {
        index,
        binary,
        token,
    } = case;
    let evidence = children.join(format!("{index:08}"));
    fs::create_dir_all(&evidence).map_err(io_error)?;
    // The harness cleared RUSTDOC_DOCTEST_BIN_PATH before spawning us; make
    // sure of it, or the case would run the whole harness again.
    let output = Command::new(&binary)
        .env_remove(RUSTDOC_BIN_PATH_ENV)
        .env_remove(CHILD_DIR_ENV)
        .env_remove(CHILD_BINARY_ENV)
        .envs(instrumented_stack_environment())
        .envs(crate::rust_runtime::evidence_environment(&token, &evidence))
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    let exit = output.status.code().unwrap_or(1);
    fs::write(
        children.join(format!("{index:08}.json")),
        serde_json::to_vec(&ChildRecord {
            index,
            exit_code: exit,
            evidence,
        })
        .expect("plain data serializes"),
    )
    .map_err(io_error)?;
    relay(&output);
    Ok(exit)
}

/// Where a case's child records how it went, when a merged harness started
/// this process as one.
pub fn doctest_child_directory() -> Option<PathBuf> {
    std::env::var_os(RUSTDOC_RUN_NB_TEST_ENV)?;
    std::env::var_os(CHILD_DIR_ENV).map(PathBuf::from)
}

/// Where the results go, when this process is standing in for rustdoc.
pub fn rustdoc_wrapper_root(arguments: &[String]) -> Option<PathBuf> {
    let root = std::env::var_os(WRAPPER_ROOT_ENV)?;
    let runtool = arguments
        .first()
        .is_some_and(|first| first == RUNTOOL_MODE_ARGUMENT);
    (!runtool).then(|| PathBuf::from(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing binary exits unsuccessfully, just like the panic the
    /// example expected. Rustdoc cannot distinguish those two outcomes.
    #[cfg(unix)]
    #[test]
    fn a_missing_batch_binary_fails_even_when_a_panic_was_expected() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("00000000");
        fs::create_dir_all(package.join("invocations")).unwrap();
        let launcher = batch_launcher(&package).unwrap();
        for (index, line, expected) in [
            (
                0,
                "test f (line 1) ... ok\n",
                "did not name the active doctest",
            ),
            (
                1,
                "test f (line 2) - should panic ... ",
                "could not launch doctest",
            ),
        ] {
            let path = package.join(format!("batch-{index:08}.stdout"));
            fs::write(&path, line).unwrap();
            let output = Command::new(&launcher)
                .arg(RUNTOOL_MODE_ARGUMENT)
                .arg(&package)
                .arg("batched")
                .arg(package.join("missing"))
                .env(BATCH_OUTPUT_ENV, &path)
                .env(crate::rust_runtime::PROBE_TOKEN_ENV, "abc")
                .output()
                .unwrap();
            assert!(!output.status.success());
            let error = package.with_extension("error");
            let reason = fs::read_to_string(&error).unwrap();
            assert!(reason.contains(expected), "{reason}");
            fs::remove_file(error).unwrap();
        }
    }

    #[test]
    fn splits_only_when_the_skips_select_every_name_once() {
        let names = (1..=16)
            .map(|line| format!("lib.rs - f (line {line})"))
            .collect::<Vec<_>>();
        let plans = package_batches(&names, &[], 2).unwrap();
        assert_eq!(plans.len(), 2);
        for (group, args) in plans {
            assert_eq!(group.len(), 8);
            let harness = parse_harness_arguments(&args);
            assert_eq!(
                group,
                names
                    .iter()
                    .filter(|n| harness.selects(n))
                    .cloned()
                    .collect::<Vec<_>>()
            );
        }
        for extra in ["lib.rs - no line", "lib.rs - f1) (line 2)"] {
            let mut ambiguous = names.clone();
            ambiguous.push(extra.to_owned());
            assert!(package_batches(&ambiguous, &[], 2).is_none());
        }
        let same_digit = (1..=16)
            .map(|line| format!("lib.rs - f (line {line}1)"))
            .collect::<Vec<_>>();
        let split = package_batches(&same_digit, &[], 2).unwrap();
        assert_eq!(split[0].0.len(), 8);
        assert_eq!(split[1].0.len(), 8);
        let same_suffix = (1..=16)
            .map(|line| format!("lib.rs - f (line {line}11)"))
            .collect::<Vec<_>>();
        assert!(package_batches(&same_suffix, &[], 2).is_none());
    }

    /// A file's doctests run in one rustdoc when its name selects exactly
    /// them and it holds more than one; every other doctest runs alone.
    #[test]
    fn doctests_are_batched_by_a_file_that_selects_exactly_them() {
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        let all = names(&[
            "src/lib.rs - a (line 1)",
            "src/lib.rs - b (line 5)",
            "src/one.rs - c (line 1)",
            "src/x.rs - d (line 1)",
            "src/x.rs - e (line 9)",
            "src/x.rs.bak - f (line 1)",
            "my file.rs - g (line 1)",
            "my file.rs - h (line 4)",
        ]);
        let (batches, singles) = file_batches(&all, &all, true, 1);
        assert_eq!(
            batches,
            [(
                "src/lib.rs".to_owned(),
                names(&["src/lib.rs - a (line 1)", "src/lib.rs - b (line 5)"])
            )]
        );
        // One doctest; a file name another holds; a file name with a space.
        assert_eq!(singles.len(), 6);
        let (batches, singles) = file_batches(&all, &all, false, 1);
        assert!(batches.is_empty());
        assert_eq!(singles.len(), all.len());
        // A name with no file is its own group.
        assert_eq!(
            file_batches(&names(&["x"]), &names(&["x"]), true, 1).1,
            ["x"]
        );
        // With idle workers, the largest batch runs as single doctests.
        let (batches, singles) = file_batches(&all, &all, true, 8);
        assert!(batches.is_empty());
        assert_eq!(singles.len(), all.len());
        let (batches, singles) = file_batches(&all, &all, true, 7);
        assert_eq!(batches.len(), 1);
        assert_eq!(singles.len(), 6);
        // A batch stays whole when a doctest of it cannot be run alone.
        let tangled = names(&["f.rs - a (line 1) b", "f.rs - b (line 1) a"]);
        assert!(isolate(&tangled[0], &tangled, &[&tangled[0]]).is_none());
        let (batches, singles) = file_batches(&tangled, &tangled, true, 8);
        assert_eq!(batches, [("f.rs".to_owned(), tangled.clone())]);
        assert!(singles.is_empty());
    }

    #[test]
    fn a_batch_needs_one_doctest_at_a_time_with_nothing_printed_between() {
        assert!(batches_allowed(&["--ignored".to_owned()]));
        for argument in [
            "--test-threads",
            "--test-threads=2",
            "--nocapture",
            "--no-capture",
            "--show-output",
        ] {
            assert!(!batches_allowed(&[argument.to_owned()]), "{argument}");
        }
    }

    #[test]
    fn the_started_doctest_is_the_last_line_with_no_result() {
        let done = "running 2 tests\ntest src/lib.rs - a (line 1) ... ok\n";
        assert_eq!(
            started_doctest(&format!(
                "{done}test src/lib.rs - b (line 5) - should panic ... "
            )),
            Some("src/lib.rs - b (line 5)".to_owned())
        );
        assert_eq!(started_doctest(done), None);
        assert_eq!(
            started_doctest("running 2 tests\ntest src/lib.rs - a"),
            None
        );
        assert_eq!(started_doctest(""), None);
    }

    #[test]
    fn a_doctest_child_names_what_its_environment_lacks() {
        let told = |unset: &str, value: &str| {
            ChildCase::from_variables(|name| {
                (name != unset).then(|| match name {
                    RUSTDOC_RUN_NB_TEST_ENV => value.into(),
                    _ => "x".into(),
                })
            })
        };
        for (unset, value, lack) in [
            (RUSTDOC_RUN_NB_TEST_ENV, "3", "case index"),
            ("", "three", "case index"),
            (CHILD_BINARY_ENV, "3", "harness binary"),
            (
                crate::rust_runtime::PROBE_TOKEN_ENV,
                "3",
                "instrumentation token",
            ),
        ] {
            let error = told(unset, value).err().unwrap();
            assert!(error.to_string().contains(lack), "{error}");
        }
        let case = told("", "3").unwrap();
        assert_eq!((case.index, case.token.as_str()), (3, "x"));
        assert_eq!(case.binary, Path::new("x"));
        // A value that is not UTF-8 is no index and no token.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            for (odd, lack) in [
                (RUSTDOC_RUN_NB_TEST_ENV, "case index"),
                (
                    crate::rust_runtime::PROBE_TOKEN_ENV,
                    "instrumentation token",
                ),
            ] {
                let error = ChildCase::from_variables(|name| {
                    Some(if name == odd {
                        std::ffi::OsString::from_vec(vec![0xff])
                    } else if name == RUSTDOC_RUN_NB_TEST_ENV {
                        "3".into()
                    } else {
                        "x".into()
                    })
                })
                .err()
                .unwrap();
                assert!(error.to_string().contains(lack), "{error}");
            }
        }
    }

    #[test]
    fn a_doctest_runner_given_no_token_names_no_evidence() {
        let error = evidence_environment(None, Path::new("e")).unwrap_err();
        assert!(
            error.to_string().contains("no instrumentation token"),
            "{error}"
        );
        let [(_, plain), (named, _)] =
            evidence_environment(Some("t".into()), Path::new("e")).unwrap();
        assert_eq!(plain, Path::new("e"));
        assert!(named.ends_with("_t"), "{named}");
    }

    #[test]
    fn isolation_picks_a_filter_and_skips_for_one_doctest() {
        let names = vec![
            "src/lib.rs - classify (line 1)".to_owned(),
            "src/lib.rs - classify (line 11)".to_owned(),
            "src/lib.rs - classify_more (line 1)".to_owned(),
            "src/other.rs - render (line 3)".to_owned(),
        ];
        for name in &names {
            let (filter, skips) = isolate(name, &names, &[name]).expect("isolated");
            assert!(name.contains(&filter));
            for other in names.iter().filter(|other| other != &name) {
                let selected =
                    other.contains(&filter) && !skips.iter().any(|skip| other.contains(skip));
                assert!(!selected, "{name}: {other} would also run");
            }
            assert!(!skips.iter().any(|skip| name.contains(skip)));
        }
        let twins = vec!["a b".to_owned(), "b a".to_owned()];
        assert_eq!(isolate("a b", &twins, &["a b"]), None);
    }

    #[test]
    fn test_args_split_on_whitespace_like_rustdoc() {
        assert_eq!(
            split_test_args(&[
                "--exact  src/lib.rs - f (line 1)".to_owned(),
                "x".to_owned()
            ]),
            ["--exact", "src/lib.rs", "-", "f", "(line", "1)", "x"]
        );
    }

    #[test]
    fn rustdoc_arguments_separate_crate_harness_and_runtool() {
        let parsed = parse_rustdoc_arguments(&[
            "--edition=2024".into(),
            "--crate-name".into(),
            "probe".into(),
            "--test".into(),
            "src/lib.rs".into(),
            "--test-args".into(),
            "--nocapture".into(),
            "--test-args=foo".into(),
            "--test-runtool".into(),
            "/usr/bin/env".into(),
            "--test-runtool-arg".into(),
            "x".into(),
            "-L".into(),
            "dependency=deps".into(),
        ]);
        assert!(parsed.test);
        assert_eq!(parsed.harness_arguments, ["--nocapture", "foo"]);
        assert_eq!(
            parsed.crate_arguments,
            [
                "--edition=2024",
                "--crate-name",
                "probe",
                "--test",
                "src/lib.rs",
                "-L",
                "dependency=deps"
            ]
        );
    }

    #[test]
    fn harness_arguments_select_the_way_libtest_does() {
        let harness = parse_harness_arguments(&[
            "--nocapture".into(),
            "--skip".into(),
            "slow".into(),
            "--test-threads".into(),
            "2".into(),
            "classify".into(),
        ]);
        assert_eq!(harness.filters, ["classify"]);
        assert_eq!(harness.skips, ["slow"]);
        assert_eq!(harness.passthrough, ["--nocapture", "--test-threads", "2"]);
        assert_eq!(harness.test_threads, Some(2));
        assert_eq!(
            parse_harness_arguments(&["--test-threads=1".into()]).test_threads,
            Some(1)
        );
        assert!(harness.selects("src/lib.rs - classify (line 1)"));
        assert!(!harness.selects("src/lib.rs - classify_slow (line 9)"));
        assert!(!harness.selects("src/lib.rs - doubled (line 12)"));
        let exact =
            parse_harness_arguments(&["--exact".into(), "src/lib.rs - doubled (line 12)".into()]);
        assert!(exact.selects("src/lib.rs - doubled (line 12)"));
        assert!(!exact.selects("src/lib.rs - doubled (line 120)"));
        assert!(parse_harness_arguments(&[]).selects("anything"));
        // `cargo test -q` passes `--quiet`: dots instead of the names each
        // pass is checked by, so every doctest pass read as running none.
        let quiet = parse_harness_arguments(&[
            "--quiet".into(),
            "-q".into(),
            "--format".into(),
            "terse".into(),
            "--format=pretty".into(),
            "--nocapture".into(),
        ]);
        assert_eq!(quiet.passthrough, ["--nocapture"]);
        assert!(quiet.filters.is_empty());
    }

    /// The runtool's records are read in order; one that cannot be read, or
    /// is not a record, fails the reading, and so does a listing that
    /// cannot be read. None is no record, and an empty listing no name.
    #[test]
    fn the_runtool_records_are_read_in_order_or_refused() {
        let package = std::env::temp_dir().join(format!(
            "supercov-doctest-records-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(read_invocations(&package).is_err());
        assert!(read_listed_names(&package).is_err());
        fs::create_dir_all(package.join("invocations")).unwrap();
        fs::create_dir_all(package.join("listed")).unwrap();
        assert!(read_listed_names(&package).unwrap().is_empty());
        fs::write(
            package.join("invocations/00000002.json"),
            r#"{"kind":"empty-harness"}"#,
        )
        .unwrap();
        fs::write(
            package.join("invocations/00000001.json"),
            r#"{"kind":"merged","cases":[]}"#,
        )
        .unwrap();
        fs::write(package.join("invocations/notes.txt"), "not a record").unwrap();
        let read = read_invocations(&package).unwrap();
        assert_eq!(
            read.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(crate::fault::during("fs.read", || read_invocations(&package)).is_err());
        fs::write(package.join("invocations/00000003.json"), "{").unwrap();
        assert!(read_invocations(&package).is_err());
        fs::write(package.join("listed/0"), "a.rs - f (line 1): test\n").unwrap();
        assert!(crate::fault::during("fs.read_to_string", || read_listed_names(&package)).is_err());
        fs::remove_dir_all(&package).unwrap();
    }

    #[test]
    fn a_quiet_merged_harness_is_named_from_its_children_failures_and_fences() {
        let root = std::env::temp_dir().join(format!(
            "supercov-quiet-doctests-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "/// ```\n/// a();\n/// ```\n/// ```ignore\n/// b();\n/// ```\n/// ```no_run\n/// c();\n/// ```\n/// ```\n/// d();\n/// ```\n",
        )
        .unwrap();
        let order = [
            "src/lib.rs - a (line 1)",
            "src/lib.rs - b (line 4)",
            "src/lib.rs - c (line 7)",
            "src/lib.rs - d (line 10)",
        ]
        .map(str::to_owned);
        let selected = order.iter().cloned().collect::<BTreeSet<_>>();
        let ran = BTreeSet::from([0, 3]);
        let text = "\nrunning 4 tests\n.i.\nsrc/lib.rs - d (line 10) --- FAILED\n\nfailures:\n\n---- src/lib.rs - d (line 10) stdout ----\nboom\n\nfailures:\n    src/lib.rs - d (line 10)\n\ntest result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let cases = quiet_cases(text, &order, &selected, &ran, &root).unwrap();
        assert_eq!(
            cases,
            [
                ("src/lib.rs - a (line 1)", "passed"),
                ("src/lib.rs - b (line 4)", "skipped"),
                ("src/lib.rs - c (line 7)", "passed"),
                ("src/lib.rs - d (line 10)", "failed"),
            ]
            .map(|(name, status)| (name.to_owned(), status.to_owned()))
        );
        // Counts that do not add up to what the harness printed name nothing.
        for wrong in [
            text.replace("2 passed", "3 passed"),
            text.replace("1 failed", "2 failed"),
            text.replace("1 ignored", "0 ignored"),
            text.replace("test result: ", "result: "),
        ] {
            assert!(
                quiet_cases(&wrong, &order, &selected, &ran, &root).is_none(),
                "{wrong}"
            );
        }
        fs::remove_dir_all(root).ok();
    }

    /// rustdoc's reports go under the package Cargo announced them for; a
    /// package nothing was asked of says so; and where a heading or a report
    /// cannot be placed, the reports are passed on as they came.
    #[test]
    fn doctest_reports_go_under_the_package_cargo_announced() {
        let package = PackageDoctests {
            package: "my-crate".into(),
            manifest_dir: PathBuf::from("/nowhere"),
            cases: vec![DoctestCase {
                name: "src/lib.rs - a (line 1)".into(),
                status: "passed".into(),
                evidence: None,
            }],
            listed: 3,
            exit_code: 0,
        };
        let report = "running 1 test\ntest src/lib.rs - a (line 1) ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.10s\n\n";
        let reports = |stdout: &str, stderr: &str, packages: &[PackageDoctests]| {
            doctest_reports(stdout, stderr, packages, false)
                .into_iter()
                .map(|announced| (announced.heading, announced.report))
                .collect::<Vec<_>>()
        };
        assert!(reports("", "", &[]).is_empty());
        let heading = "   Doc-tests my_crate";
        assert_eq!(
            reports(report, heading, std::slice::from_ref(&package)),
            [(Some(heading.to_owned()), report.to_owned())]
        );
        let unasked = reports("", "", std::slice::from_ref(&package));
        assert_eq!(unasked.len(), 1);
        assert!(unasked[0].1.contains("3 filtered out"), "{unasked:?}");
        assert_eq!(
            reports(report, "   Doc-tests other", std::slice::from_ref(&package)),
            [(None, report.to_owned())]
        );
        let stray = "running 1 test\ntest src/lib.rs - z (line 9) ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s\n";
        assert_eq!(
            reports(
                &format!("{report}{stray}"),
                heading,
                std::slice::from_ref(&package)
            ),
            [(None, format!("{report}{stray}"))]
        );
    }

    #[test]
    fn harness_lines_drop_the_test_mode_libtest_appends() {
        assert_eq!(
            harness_lines(
                "test src/lib.rs - f (line 9) - compile ... ok\ntest src/lib.rs - g (line 2) - compile fail ... FAILED\ntest src/map.rs - h (line 1632) - should panic ... ok\n"
            ),
            [
                ("src/lib.rs - f (line 9)".to_owned(), "passed".to_owned()),
                ("src/lib.rs - g (line 2)".to_owned(), "failed".to_owned()),
                ("src/map.rs - h (line 1632)".to_owned(), "passed".to_owned()),
            ]
        );
    }

    #[test]
    fn harness_lines_and_listings_are_read_as_libtest_prints_them() {
        let text = "\nrunning 3 tests\ntest src/lib.rs - a (line 1) ... ok\ntest src/lib.rs - b (line 5) ... FAILED\ntest src/lib.rs - c (line 9) ... ignored, needs network\n\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out\n";
        assert_eq!(
            harness_lines(text),
            [
                ("src/lib.rs - a (line 1)".to_owned(), "passed".to_owned()),
                ("src/lib.rs - b (line 5)".to_owned(), "failed".to_owned()),
                ("src/lib.rs - c (line 9)".to_owned(), "skipped".to_owned()),
            ]
        );
        assert_eq!(
            listed_names(
                "src/lib.rs - a (line 1): test\nsrc/lib.rs - b (line 5): test\n\n3 tests, 0 benchmarks\n"
            ),
            ["src/lib.rs - a (line 1)", "src/lib.rs - b (line 5)"]
        );
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    /// rustdoc's own arguments and the harness's, taken apart the way each
    /// reads them; a flag left without its value at the end is dropped.
    #[test]
    fn rustdoc_and_harness_arguments_are_taken_apart_as_each_reads_them() {
        let parsed = parse_rustdoc_arguments(&strings(&[
            "--test",
            "--test-args",
            "a b",
            "--test-runtool",
            "x",
            "--test-runtool-arg",
            "y",
            "--test-args=c",
            "--test-runtool=z",
            "--crate-name",
            "k",
            "--test-args",
        ]));
        assert!(parsed.test);
        assert_eq!(parsed.crate_arguments, ["--test", "--crate-name", "k"]);
        assert_eq!(parsed.harness_arguments, ["a b", "c"]);
        assert!(!parse_rustdoc_arguments(&strings(&["--crate-name", "k"])).test);
        let harness = parse_harness_arguments(&strings(&[
            "--skip=s1",
            "--skip",
            "s2",
            "-q",
            "--format=terse",
            "--format",
            "json",
            "--exact",
            "--list",
            "--test-threads",
            "2",
            "-Z",
            "x",
            "--nocapture",
            "filter",
            "--logfile",
        ]));
        assert_eq!(harness.filters, ["filter"]);
        assert_eq!(harness.skips, ["s1", "s2"]);
        assert!(harness.exact && harness.list);
        assert_eq!(
            harness.passthrough,
            ["--test-threads", "2", "-Z", "x", "--nocapture", "--logfile"]
        );
        assert!(
            parse_harness_arguments(&strings(&["--skip"]))
                .skips
                .is_empty()
        );
    }

    /// libtest's result lines, read by name and outcome, the mode it
    /// appends taken off; a fence marks a doctest ignored by its attributes.
    #[test]
    fn harness_lines_and_fence_attributes_are_read_as_libtest_prints_them() {
        let lines = harness_lines(
            "running 5 tests\ntest a ... ok\ntest b ... FAILED\ntest c ... ignored\ntest d ... bench\nnoise\ntest src/lib.rs - f (line 3) - compile fail ... ok\n",
        );
        assert_eq!(
            lines,
            [
                ("a".to_owned(), "passed".to_owned()),
                ("b".to_owned(), "failed".to_owned()),
                ("c".to_owned(), "skipped".to_owned()),
                ("src/lib.rs - f (line 3)".to_owned(), "passed".to_owned()),
            ]
        );
        let root = std::env::temp_dir().join(format!(
            "supercov-fence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        fs::write(
            root.join("src/lib.rs"),
            "/// ```ignore\n/// ```rust,ignore-wasm32\n/// ```rust no_run\n/// ```\n",
        )
        .unwrap();
        for (name, ignored) in [
            ("src/lib.rs - f (line 1)", true),
            ("src/lib.rs - f (line 2)", true),
            ("src/lib.rs - f (line 3)", false),
            ("src/lib.rs - f (line 4)", false),
            ("src/lib.rs - f (line 9)", false),
            ("src/missing.rs - f (line 1)", false),
            ("src/lib.rs - f", false),
            ("plain", false),
        ] {
            assert_eq!(fence_says_ignore(name, &root), ignored, "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sequence_that_cannot_be_claimed_is_an_error_not_a_retry() {
        // Nothing can create a file in procfs, so the first claim fails with
        // an error other than an existing claim.
        let error = next_sequence(Path::new("/proc/self"), "").unwrap_err();
        assert!(matches!(error, RustTestRunnerError::Io(_)), "{error}");
    }

    #[test]
    fn a_rustdoc_the_user_configured_is_the_one_run() {
        let project = PreparedRustProject::empty(std::env::temp_dir());
        let invocation = crate::rust_test_runner::cargo_invocation(
            &project.workspace_root,
            &["cargo".into(), "test".into()],
        )
        .unwrap();
        assert_eq!(
            real_rustdoc(Some("/opt/rustdoc-wrapper".into()), &project, &invocation).unwrap(),
            PathBuf::from("/opt/rustdoc-wrapper")
        );
        // A toolchain without rustdoc is named, not run.
        let error = rustdoc_in(Path::new("/nonexistent-toolchain")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("the selected toolchain has no rustdoc at /nonexistent-toolchain"),
            "{error}"
        );
    }

    /// `run_doctests` against a script standing in for Cargo, which leaves
    /// in the wrapper's results root what `setup` writes there, prints
    /// `stdout` and `stderr`, and exits with `status`.
    #[cfg(unix)]
    fn doctests_through(
        command: &[&str],
        setup: &str,
        stdout: &str,
        stderr: &str,
        status: i32,
    ) -> (Result<Vec<RawTestResult>, RustTestRunnerError>, String, i32) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "supercov-fake-doctests-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("workspace")).unwrap();
        fs::write(root.join("stdout"), stdout).unwrap();
        fs::write(root.join("stderr"), stderr).unwrap();
        fs::write(
            root.join("cargo.draft"),
            format!(
                "#!/bin/sh\ncd \"$SUPERCOV_DOCTEST_WRAPPER_ROOT/packages\"\n{setup}\ncat '{0}/stdout'\ncat '{0}/stderr' >&2\nexit {status}\n",
                root.display()
            ),
        )
        .unwrap();
        // Copied by another process, so no descriptor to it is held open
        // here while a test thread forks.
        assert!(
            Command::new("cp")
                .arg(root.join("cargo.draft"))
                .arg(root.join("cargo"))
                .status()
                .unwrap()
                .success()
        );
        fs::set_permissions(root.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
        let project = PreparedRustProject::empty(root.join("workspace"));
        let mut words = vec![root.join("cargo").display().to_string()];
        words.extend(command.iter().map(|word| (*word).to_owned()));
        let invocation =
            crate::rust_test_runner::cargo_invocation(&project.workspace_root, &words).unwrap();
        let selection =
            crate::rust_test_runner::rust_cargo_execution_selection(&invocation).unwrap();
        let mut diagnostics = Vec::new();
        let mut exit = 0;
        let results = run_doctests(
            &project,
            &invocation,
            &selection,
            &root.join("results"),
            "run",
            &mut diagnostics,
            &mut exit,
        );
        fs::remove_dir_all(&root).ok();
        (
            results.map(|rs| rs.into_iter().map(|(raw, _)| raw).collect()),
            String::from_utf8(diagnostics).unwrap(),
            exit,
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_package_whose_doctests_could_not_be_attributed_fails_the_run() {
        let (results, _, _) = doctests_through(
            &["test", "--doc"],
            "printf 'doctest x ran more than once' > 00000000.error",
            "",
            "",
            101,
        );
        let error = results.unwrap_err().to_string();
        assert!(
            error.contains(
                "doctest attribution could not be established: doctest x ran more than once"
            ),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn no_library_to_document_is_no_doctests_unless_they_were_asked_for() {
        let stderr = "error: no library targets found in package `worker`";
        let (results, _, exit) = doctests_through(&["test"], "", "", stderr, 101);
        assert!(results.unwrap().is_empty());
        assert_eq!(exit, 0);
        let (results, _, _) = doctests_through(&["test", "--doc"], "", "", stderr, 101);
        assert!(
            matches!(results, Err(RustTestRunnerError::CargoFailed(output)) if output == stderr)
        );
        // Any other failure with no doctest run is the build's.
        let stderr = "error: could not compile `fixture`";
        let (results, _, _) = doctests_through(&["test"], "", "", stderr, 101);
        assert!(
            matches!(results, Err(RustTestRunnerError::CargoFailed(output)) if output == stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_doctest_the_report_does_not_name_is_named() {
        let record = serde_json::json!({
            "package": "fixture",
            "manifest_dir": "/nowhere",
            "cases": [
                {"name": "src/lib.rs - unseen (line 1)", "status": "failed", "evidence": null},
                {"name": "src/lib.rs - seen (line 5)", "status": "failed", "evidence": null},
            ],
            "listed": 2,
            "exit_code": 101,
        });
        let (results, diagnostics, exit) = doctests_through(
            &["test", "--doc"],
            &format!("printf '%s' '{record}' > 00000000.json"),
            "\nrunning 1 test\ntest src/lib.rs - seen (line 5) ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            101,
        );
        assert_eq!(results.unwrap().len(), 2);
        assert_eq!(exit, 101);
        assert!(
            diagnostics.contains("[supercov] Rust doctest failed: src/lib.rs - unseen (line 1)"),
            "{diagnostics}"
        );
        assert!(
            !diagnostics.contains("[supercov] Rust doctest failed: src/lib.rs - seen"),
            "{diagnostics}"
        );
        // The empty evidence of a case that never ran, not made.
        let (results, _, _) = crate::fault::during(
            "fs.create_dir_all#rust-owned-doctests.run-doctests.create-dir-all",
            || {
                doctests_through(
                    &["test", "--doc"],
                    &format!("printf '%s' '{record}' > 00000000.json"),
                    "",
                    "",
                    101,
                )
            },
        );
        assert!(
            matches!(results, Err(RustTestRunnerError::Io(_))),
            "{results:?}"
        );
        // A package's record that is not JSON; a package's error that
        // cannot be read.
        let (results, _, _) = doctests_through(
            &["test", "--doc"],
            "printf '{' > 00000000.json",
            "",
            "",
            101,
        );
        assert!(results.is_err(), "{results:?}");
        let (results, _, _) = crate::fault::during(
            "fs.read_to_string#rust-owned-doctests.run-doctests.read-to-string",
            || {
                doctests_through(
                    &["test", "--doc"],
                    "printf 'x' > 00000000.error",
                    "",
                    "",
                    101,
                )
            },
        );
        assert!(
            matches!(results, Err(RustTestRunnerError::Io(_))),
            "{results:?}"
        );
    }

    #[test]
    fn nothing_given_is_nothing_read() {
        assert_eq!(parse_rustdoc_arguments(&[]), RustdocArguments::default());
        assert_eq!(isolate("", &[], &[""]), None);
        let order = ["src/lib.rs - a (line 1)".to_owned()];
        for summary in [
            "test result: ok. 0 failed; 0 ignored",
            "test result: ok. 1 passed; 0 ignored",
            "test result: ok. 1 passed; 0 failed",
        ] {
            assert_eq!(
                quiet_cases(
                    summary,
                    &order,
                    &BTreeSet::new(),
                    &BTreeSet::new(),
                    Path::new(".")
                ),
                None,
                "{summary}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_run_with_no_doctest_package_is_no_doctests() {
        let (results, diagnostics, exit) = doctests_through(&["test", "--doc"], "", "", "", 0);
        assert!(results.unwrap().is_empty());
        assert_eq!(exit, 0);
        assert_eq!(diagnostics, "");
    }
}
