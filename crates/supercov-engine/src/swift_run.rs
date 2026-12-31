//! Public, isolated Swift coverage run lifecycle.
//!
//! The user's command runs in a copy of the project, unchanged. A `swift`
//! before the toolchain's on its path puts probes into the package that is
//! about to be built or tested, and then has the toolchain's do what it was
//! asked (`crate::swift_tools`, `crate::swift_build`).
//!
//! What the last run built is moved into the next run's copy, so that only
//! what changed is built again.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::fault_fs as fs;
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{FrontendIntegrityInputs, create_explicit_run_integrity};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_scratch_tree_deferred, remove_stored_tree_deferred,
};
use crate::orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings};
use crate::source_discovery::{
    ExplicitSourceRoots, configured_source_roots, fold_roots_into_configuration,
};
use crate::swift_build::{Package, carry, evidence_in, packages_of, variables};
use crate::swift_evidence::{
    name_kinds, read_swift_evidence, swift_coverage_model, swift_declaration,
};
use crate::swift_map::{Measured, measured};
use crate::swift_project::{SwiftFiles, discover_swift_files, swift_integrity_inputs};
use crate::swift_tools::{home, path_without};
use crate::workspace::{
    Asked, CommandOutputs, canonicalize_simplified, console_names, describe_command_outputs,
    keep_times, recover_cached_workspace, replace_workspace_as_asked, sync_outputs_of,
    workspace_output_baseline,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectSwiftRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// Supercov's own program, which commands start in the place of `swift`.
    pub program: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectSwiftRunResult {
    pub run_id: String,
    pub run_directory: PathBuf,
    pub exit_code: i32,
    pub tests: usize,
    pub source_files: usize,
    pub metadata: RunMetadata,
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

/// The fingerprint a later query compares against the stored run.
pub fn current_swift_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    // fault-site: swift-run.current-swift-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = discover_swift_files(&root)?;
    integrity_of(&root, &files, command, source_roots)
}

fn integrity_of(
    root: &Path,
    files: &SwiftFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut inputs = swift_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    create_explicit_run_integrity(root, &inputs, &FrontendIntegrityInputs::embedded_swift())
        .map_err(|error| error.to_string())
}

/// What a copy's builds are for. Each is compiled from other sources, so the
/// copy of one is kept while a run makes the other's in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose<'a> {
    Coverage,
    Mutants(&'a BTreeSet<String>),
}

/// The files whose mutants the next Swift invocation will compile.
pub(crate) const PLANNED: &str = ".supercov/swift-files.json";

/// Where a copy says what it was built for, and where the project keeps the
/// copies whose place another has.
const PURPOSE: &str = ".supercov/swift-purpose";
const KEPT: &str = ".supercov/cache/swift/kept";

/// Copies the project, and gives the copy what the last run built in its own.
pub(crate) fn copied(
    root: &Path,
    lock: &ProjectLock,
    files: &SwiftFiles,
    purpose: Purpose<'_>,
) -> Result<PathBuf, String> {
    // Swift packages keep sources in directories that are a build's output
    // elsewhere.
    let own = files.sources.iter().chain(&files.tests);
    let kept = own.filter_map(|file| file.split_once('/'));
    let kept = kept.map(|(directory, _)| directory);
    let kept = kept.collect::<BTreeSet<_>>();
    let asked = Asked {
        linked: &[],
        kept: &kept.into_iter().collect::<Vec<_>>(),
    };
    let (workspace, replaced) = replace_workspace_as_asked(root, lock, &[], &files.outputs, asked)
        .map_err(|error| error.to_string())?;
    let (purpose, planned) = match purpose {
        Purpose::Coverage => ("Coverage", None),
        Purpose::Mutants(files) => (
            "Mutants",
            Some(serde_json::to_vec(files).expect("plain data serializes")),
        ),
    };
    // fault-site: swift-run.purpose
    fs::create_dir_all(workspace.join(".supercov"))
        .and_then(|()| fs::write(workspace.join(PURPOSE), purpose))
        .and_then(|()| match &planned {
            Some(bytes) => fs::write(workspace.join(PLANNED), bytes),
            None => Ok(()),
        })
        .map_err(|error| format!("{}: {error}", workspace.display()))?;
    let kept = |purpose: &str| {
        let name = format!("{}-{purpose}", lock.copy());
        root.join(KEPT).join(name)
    };
    let before = replaced.as_ref();
    let before = before.and_then(|replaced| fs::read_to_string(replaced.join(PURPOSE)).ok());
    let mut left = replaced.into_iter().collect::<Vec<_>>();
    if before.as_deref() != Some(purpose) {
        if let (Some(before), Some(replaced)) = (before, left.first()) {
            // One that cannot be kept is built again.
            let _ = fs::create_dir_all(root.join(KEPT));
            // fault-site: swift-run.kept
            if fs::rename(replaced, kept(&before)).is_ok() {
                left.clear();
            }
        }
        left.extend(Some(kept(purpose)).filter(|kept| kept.is_dir()));
    }
    // Callers can contain the body of another file's inlined function.
    // SwiftPM need not rebuild those callers when that file gains a mutant.
    // Carry a build only across identical selections of files.
    if let Some(replaced) = left.last().filter(|previous| {
        planned.as_ref().is_none_or(|files| {
            fs::read(previous.join(PLANNED)).is_ok_and(|before| &before == files)
        })
    }) {
        // A build compiles what is newer than what it made: what is as it was
        // keeps the time it had. What was built comes after, times and all.
        keep_times(replaced, &workspace);
        carry(replaced, &workspace);
    }
    for replaced in left {
        // fault-site: swift-run.copied
        remove_scratch_tree_deferred(root, &replaced)
            .map(drop)
            .map_err(|error| error.to_string())?;
    }
    Ok(workspace)
}

/// The variables the command runs with: `home` is Supercov's part of a Swift
/// build, and `copy` where the project is copied to.
pub(crate) fn environment(
    program: &Path,
    run_id: &str,
    home: &Path,
    copy: &Path,
) -> Result<Vec<(OsString, OsString)>, String> {
    // A test of Supercov's own runs in the command of another run.
    let inherited = std::env::vars_os()
        .filter(|(name, _)| !name.to_string_lossy().starts_with("SUPERCOV_SWIFT_"));
    let path = path_without(&std::env::var_os("PATH").unwrap_or_default());
    let first = std::iter::once(home.join("bin"));
    let path = std::env::join_paths(first.chain(std::env::split_paths(&path)))
        .map_err(|error| format!("{}: {error}", home.display()))?;
    let mut environment = crate::rust_runtime::measured_environment(
        inherited.filter(|(name, _)| name != "PATH"),
        None,
        run_id,
    );
    environment.push(("PATH".into(), path));
    environment.extend(variables(program, copy, home));
    Ok(environment)
}

pub fn run_direct_swift(
    request: &DirectSwiftRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectSwiftRunResult, String> {
    let is_empty = request.command.is_empty();
    let refused = is_empty.then_some("test command must not be empty");
    if let Some(why) = refused.or(NOT_HERE) {
        return Err(why.into());
    }
    let total_started = Instant::now();
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    let initialization_ms = elapsed_ms(total_started);
    let work_directory = root.join(".supercov/work").join(&request.run_id);
    // Where the processes wrote, once the tests were measured: a run that
    // fails after that has evidence that cost the suite its wall clock.
    let kept = std::cell::RefCell::new(None::<PathBuf>);
    let result = (|| {
        let recovered = recover_abandoned_runs(&root, &request.started_at)
            .map_err(|error| error.to_string())?;
        if !recovered.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] recovered abandoned run(s): {}",
                recovered.join(", ")
            );
        }

        let adapter_started = Instant::now();
        let ambient = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
        let source_roots = configured_source_roots(&ambient);
        let files = discover_swift_files(&root)?;
        let paths = swift_integrity_inputs(&files, &request.command).assertion_paths();
        let source_inputs = crate::source_capture::capture(&root, "swift", paths)?;
        let integrity = integrity_of(&root, &files, &request.command, source_roots.as_deref())?;
        if files.sources.is_empty() {
            return Err(NOTHING_TO_MEASURE.into());
        }

        let workspace_started = Instant::now();
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        let home = home(&root)?;
        let workspace = copied(&root, &lock, &files, Purpose::Coverage)?;
        crate::workspace::keep_supercov_out_of_scans(&workspace);
        let workspace_preparation_ms = elapsed_ms(workspace_started);

        let roots = ExplicitSourceRoots::from_environment_in(&root, &workspace, &ambient)
            .map_err(|error| error.to_string())?;
        let names = console_names(&root, &workspace);
        let environment = environment(&request.program, &request.run_id, &home, &workspace)?;
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected Swift; instrumenting {} source file(s) in isolated workspace {}",
            files.sources.len(),
            workspace.display()
        );

        let plan = ExecutionPlan {
            preparation: Vec::new(),
            test: ExecutionPhase {
                name: "test".into(),
                kind: PhaseKind::Test,
                command: CommandSpec {
                    program: request.command[0].clone().into(),
                    arguments: request.command[1..].iter().map(OsString::from).collect(),
                    cwd: workspace.clone(),
                    environment: Some(environment),
                    captured_output: None,
                    keep_failed_output: false,
                    console: Some(names),
                },
            },
        };
        let options = SupervisionOptions::from_environment().map_err(|error| error.to_string())?;
        // What is in the copy now is Supercov's; what the command adds to
        // it or changes is the command's, and belongs in the project.
        let before = workspace_output_baseline(&workspace).map_err(|error| error.to_string())?;
        let source_inputs = source_inputs.manifest_beside_tests(&root);
        crate::lifecycle::sweep_replaced_beside_tests(&root);
        let commands_started = Instant::now();
        let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())?;
        let commands_ms = elapsed_ms(commands_started);
        let outputs = sync_outputs_of(
            CommandOutputs::Swift,
            &root,
            &workspace,
            &before,
            &BTreeSet::new(),
        )
        .map_err(|error| error.to_string())?;
        // What stayed is what the build made, which nobody asked for: only
        // what flowed back is said.
        for line in describe_command_outputs(&outputs)
            .into_iter()
            .filter(|line| !line.contains("stayed in the isolated workspace"))
        {
            let _ = writeln!(diagnostics, "{line}");
        }
        if let Some(signal) = execution.interrupted_signal {
            return Err(format!(
                "the test command was interrupted by {}; no run was published",
                signal.name()
            ));
        }
        let exit_code = execution.exit_code;

        let publication_started = Instant::now();
        let mut packages = packages_of(&workspace);
        // Those that this run built, and not the one before it.
        packages.retain(|(place, _)| evidence_in(place).is_dir());
        let places = packages.iter().map(|(place, _)| place.as_path());
        let places = places.collect::<Vec<_>>();
        crate::swift_again::keep(&workspace, &places, exit_code == 0);
        let took = packages
            .iter()
            .map(|(_, package)| package.took)
            .sum::<u64>() as f64;
        let instrumented_build_ms = took.min(commands_ms);
        let test_command_ms = commands_ms - instrumented_build_ms;
        let measured = measured(&packages, files, roots.as_ref())?;
        let recorded = read_swift_evidence(&workspace, &packages, &measured.bases)?;
        let recorded = recorded.assemble(&measured, exit_code);
        if recorded.evidence.tests.is_empty() {
            return Err(nothing_recorded(&packages, &measured, exit_code));
        }
        kept.replace(Some(workspace.join(crate::swift_build::STATE)));
        let mut published = build_frontend_run(OwnedRunInputs {
            declaration: swift_declaration(),
            manifest: &measured.manifest,
            probes: &measured.probes,
            evidence: &recorded.evidence,
            outcomes: &recorded.outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: swift_coverage_model(),
        });
        name_kinds(&mut published.request.raw_results);
        // Before anything is written: a run that cannot be read back is not
        // a run.
        validate_frontend_report_request(&published.declaration, &published.request)
            .map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
        let mut entries = published.archive_entries();
        entries.push(crate::swift_mutants::listed(&packages, &measured));
        let (raw, archived) = crate::lifecycle::archive_entries(entries, inputs, &archive_path)?;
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
            timings: Some(RunTimings {
                initialization_ms,
                workspace_preparation_ms,
                adapter_setup_ms,
                instrumented_build_ms,
                test_command_ms,
                evidence_publication_ms: elapsed_ms(publication_started),
            }),
            merged: None,
            parents: None,
            source_roots,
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
        // fault-site: swift-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        let tests = recorded.outcomes.iter().filter(|outcome| !outcome.setup);
        let result = DirectSwiftRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: tests.count(),
            source_files: measured.sources.len(),
            metadata,
        };
        // The process that made them ends here.
        std::mem::forget((packages, measured, recorded, published));
        Ok(result)
    })();
    let result = result.map_err(|error: String| match kept.take() {
        Some(evidence) => note_kept_evidence(&root, &evidence, &request.run_id, error),
        None => error,
    });
    if result.is_err() {
        let _ = remove_stored_tree_deferred(&root, &work_directory);
    }
    let release = lock.release().map_err(|error| error.to_string());
    result.and_then(|result| release.map(|()| result))
}

/// Why no Swift is measured on this system.
#[cfg(windows)]
const NOT_HERE: Option<&str> =
    Some("Supercov measures Swift on macOS and on Linux, and not on Windows yet");
#[cfg(not(windows))]
const NOT_HERE: Option<&str> = None;

const NOTHING_TO_MEASURE: &str = "no Swift source files were found to measure: every one here is a test, a manifest or beside the product. Name the directories that hold your own code in SUPERCOV_SOURCE_ROOTS";

/// Why a command that ran left nothing to publish.
fn nothing_recorded(
    packages: &[(PathBuf, Package)],
    measured: &Measured,
    exit_code: i32,
) -> String {
    if exit_code != 0 {
        return format!(
            "the test command exited {exit_code} before any test reported an outcome; its own output above says why, and no run was published"
        );
    }
    if packages.is_empty() {
        return "Supercov measured no build of a Swift package or an Xcode project in its copy, though the command passed. What it says above is why, or `swift` and `xcodebuild` were not started from the PATH, where Supercov stands in for them: have the command start them by those names, and not by the path of one toolchain; no run was published".into();
    }
    if measured.sources.is_empty() {
        return "the command built a Swift package that has no source files Supercov measures; no run was published".into();
    }
    "no Swift test recorded evidence, though the command passed: it ran none of the source files Supercov measures; no run was published".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swift_run_refuses_an_empty_command() {
        let root = std::env::temp_dir().join("never-created");
        let request = DirectSwiftRunRequest {
            root: root.clone(),
            command: Vec::new(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            program: "supercov".into(),
        };
        let error = run_direct_swift(&request, &mut Vec::new()).unwrap_err();
        assert_eq!(error, "test command must not be empty");
        assert!(!root.exists());
    }
}
