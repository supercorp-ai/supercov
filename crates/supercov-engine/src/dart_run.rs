//! Public, isolated Dart and Flutter coverage run lifecycle.
//!
//! The probes are in the project's own sources, so the run copies the project
//! and has the user's command run in the copy, as it is: `dart test`,
//! `flutter test` or whatever starts them compiles what is there.
//!
//! Each isolate writes what it reached to a file of its own, and the run puts
//! them together once the command has ended.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::dart_evidence::{dart_coverage_model, dart_declaration, name_kinds, read_dart_evidence};
use crate::dart_project::{
    DartFiles, RUNTIME, dart_integrity_inputs, discover_dart_files, prepare_dart_project,
};
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{FrontendIntegrityInputs, create_explicit_run_integrity};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_scratch_tree_deferred, remove_stored_tree_deferred,
};
use crate::orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::project_discovery::expanded_command;
use crate::run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings};
use crate::source_discovery::{
    ExplicitSourceRoots, configured_source_roots, fold_roots_into_configuration,
};
use crate::workspace::{
    CommandOutputs, Dependencies, WorkspaceRepository, beside_copy, cached_workspace_path,
    canonicalize_simplified, console_names, continue_timed_workspace, describe_command_outputs,
    recover_cached_workspace, sync_outputs_of, workspace_output_baseline,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectDartRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectDartRunResult {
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
pub fn current_dart_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    // fault-site: dart-run.current-dart-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = discover_dart_files(&root, source_roots.is_some())?;
    integrity_of(&root, &files, command, source_roots)
}

fn integrity_of(
    root: &Path,
    files: &DartFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut inputs = dart_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    create_explicit_run_integrity(root, &inputs, &FrontendIntegrityInputs::embedded_dart())
        .map_err(|error| error.to_string())
}

pub fn run_direct_dart(
    request: &DirectDartRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectDartRunResult, String> {
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    let total_started = Instant::now();
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    let initialization_ms = elapsed_ms(total_started);
    let work_directory = root.join(".supercov/work").join(&request.run_id);
    // Where the isolates wrote, once the tests were measured: a run that
    // fails after that has evidence that cost the suite its wall clock.
    let measured = std::cell::RefCell::new(None::<PathBuf>);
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
        let ambient = std::env::vars().collect::<BTreeMap<_, _>>();
        let source_roots = configured_source_roots(&ambient);
        let files = discover_dart_files(&root, source_roots.is_some())?;
        let paths = dart_integrity_inputs(&files, &request.command).assertion_paths();
        let source_inputs = crate::source_capture::capture(&root, "dart", paths)?;
        let integrity = integrity_of(&root, &files, &request.command, source_roots.as_deref())?;
        let workspace = cached_workspace_path(&root, &lock);
        let roots = ExplicitSourceRoots::from_environment_in(&root, &root, &ambient)
            .map_err(|error| error.to_string())?;
        let mut project = prepare_dart_project(&root, &workspace, files, roots.as_ref())?;
        for line in describe_unmeasured(&project.unparseable) {
            let _ = writeln!(diagnostics, "{line}");
        }
        if project.measured == 0 {
            return Err(format!(
                "none of the {} Dart source file(s) could be read, so the run would measure nothing",
                project.unparseable.len()
            ));
        }

        let workspace_started = Instant::now();
        let recovered = recover_cached_workspace(&root, &lock);
        let beside = recovered.and_then(|_| beside_copy(&root, &lock));
        let beside = beside.map_err(|error| error.to_string())?;
        let dependencies = Dependencies::start(
            &root,
            &request.command,
            beside("dependencies"),
            workspace.clone(),
        );
        let repository = WorkspaceRepository::start(&root, beside("repository"));
        let left = crate::dart_workspace::not_copied(&root, &project);
        let kept = crate::dart_workspace::kept(&root, &workspace, &project);
        let (copy, last) = continue_timed_workspace(&root, &lock, &kept, &left, dependencies)
            .map_err(|error| error.to_string())?;
        // Tools that ask git where the project begins are told of the copy;
        // one without git goes on.
        let _ = repository.place(&workspace);
        let workspace_preparation_ms = elapsed_ms(workspace_started);
        let resolved = crate::dart_workspace::furnish(
            &root,
            &copy,
            last.as_deref(),
            &project,
            &request.command,
        )?;
        if let Some(last) = last {
            // fault-site: dart-run.remove-last
            remove_scratch_tree_deferred(&root, &last).map_err(|error| error.to_string())?;
        }
        if !resolved {
            let get = resolver(&project.files);
            let _ = writeln!(
                diagnostics,
                "[supercov] the project's packages are not resolved, so the command does it in the copy, in each run; `{get}` in the project does it once"
            );
        }
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected Dart; instrumenting {} source file(s) in isolated workspace {}",
            project.measured,
            workspace.display()
        );

        let test_started = Instant::now();
        let environment =
            crate::rust_runtime::measured_environment(std::env::vars_os(), None, &request.run_id);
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
                    console: Some(console_names(&root, &workspace)),
                },
            },
        };
        let options = SupervisionOptions::from_environment().map_err(|error| error.to_string())?;
        // What is in the copy now is Supercov's; what the command adds to
        // it or changes is the command's, and belongs in the project.
        let before = workspace_output_baseline(&workspace).map_err(|error| error.to_string())?;
        let source_inputs = source_inputs.manifest_beside_tests(&root);
        crate::lifecycle::sweep_replaced_beside_tests(&root);
        let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())?;
        let test_command_ms = elapsed_ms(test_started);
        let rewritten = project.written.iter().map(|(file, _)| file.into());
        let outputs = sync_outputs_of(
            CommandOutputs::Dart,
            &root,
            &workspace,
            &before,
            &rewritten.collect(),
        )
        .map_err(|error| error.to_string())?;
        for line in describe_command_outputs(&outputs) {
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
        let directory = workspace.join(RUNTIME).join("evidence");
        let recorded = read_dart_evidence(&directory, &project, exit_code)?;
        if recorded.evidence.tests.is_empty() {
            let command = expanded_command(&root, &request.command);
            return Err(nothing_recorded(&command, exit_code));
        }
        measured.replace(Some(directory));
        let limitation = recorded.limitation.clone();
        project.manifest.limitations.extend(limitation);
        let mut run = build_frontend_run(OwnedRunInputs {
            declaration: dart_declaration(),
            manifest: &project.manifest,
            probes: &project.probes,
            evidence: &recorded.evidence,
            outcomes: &recorded.outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: dart_coverage_model(),
        });
        name_kinds(&mut run.request.raw_results);
        // Before anything is written: a run that cannot be read back is not
        // a run.
        validate_frontend_report_request(&run.declaration, &run.request)
            .map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let mut entries = run.archive_entries();
        // As `supercov mutants` measures: the run's mutants, which a later
        // pass then plans from without measuring again.
        if crate::go_run::mutants_requested() {
            let mut points = BTreeMap::<String, BTreeSet<String>>::new();
            project.manifest.points.iter().for_each(|point| {
                let of_file = points.entry(point.file.clone()).or_default();
                of_file.insert(point.id.clone());
            });
            let listed = crate::dart_mutants::list_mutants(&root, &points);
            entries.push(crate::evidence_archive::EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(&listed.mutants).expect("plain data serializes"),
            });
        }
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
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
                instrumented_build_ms: 0.0,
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
        // fault-site: dart-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        let tests = recorded.outcomes.iter().filter(|outcome| !outcome.setup);
        let result = DirectDartRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: tests.count(),
            source_files: project.measured,
            metadata,
        };
        // The process that made them ends here.
        std::mem::forget((project, recorded, run));
        Ok(result)
    })();
    let result = result.map_err(|error: String| match measured.take() {
        Some(evidence) => note_kept_evidence(&root, &evidence, &request.run_id, error),
        None => error,
    });
    if result.is_err() {
        let _ = remove_stored_tree_deferred(&root, &work_directory);
    }
    let release = lock.release().map_err(|error| error.to_string());
    result.and_then(|result| release.map(|()| result))
}

/// The files that were not read, a line for each reason.
fn describe_unmeasured(files: &[(String, String)]) -> Vec<String> {
    let mut reasons = Vec::<(&str, &str, usize)>::new();
    for (file, reason) in files {
        match reasons.iter_mut().find(|(_, other, _)| other == reason) {
            Some((_, _, more)) => *more += 1,
            None => reasons.push((file, reason, 0)),
        }
    }
    let lines = reasons.into_iter().map(|(file, reason, more)| {
        let others = match more {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        format!("[supercov] could not measure {file}{others}: {reason}")
    });
    lines.collect()
}

/// The platforms whose tests a browser runs.
const BROWSERS: [&str; 5] = ["chrome", "edge", "firefox", "node", "safari"];

/// Why a command that ran left nothing to publish.
fn nothing_recorded(command: &str, exit_code: i32) -> String {
    let mut words = command.split([' ', '=', ',']);
    if let Some(browser) = words.find(|word| BROWSERS.contains(word)) {
        return format!(
            "no Dart test recorded evidence (the command exited {exit_code}): tests on `{browser}` are compiled to JavaScript or WebAssembly, which Supercov does not measure yet; no run was published"
        );
    }
    if exit_code == 0 {
        return "no Dart test recorded evidence, though the command passed: it ran none of the source files Supercov measures; no run was published".into();
    }
    format!(
        "the test command exited {exit_code} before any test reported an outcome; its own output above says why, and no run was published"
    )
}

/// What resolves the packages of a project.
fn resolver(files: &crate::dart_project::DartFiles) -> &'static str {
    if files.uses_flutter() {
        "flutter pub get"
    } else {
        "dart pub get"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(root: &Path, command: &[&str]) -> DirectDartRunRequest {
        DirectDartRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "run_of_this_test".into(),
            started_at: "2026-12-26T00:00:00.000Z".into(),
        }
    }

    #[test]
    fn a_run_refuses_an_empty_command() {
        let refused = run_direct_dart(&request(Path::new("nowhere"), &[]), &mut Vec::new());
        assert_eq!(refused.unwrap_err(), "test command must not be empty");
    }

    /// A run whose process died is cleaned up by the next one, which says so
    /// whatever comes of its own.
    #[test]
    fn a_run_recovers_one_that_died() {
        use crate::lifecycle::{RunState, RunStateStatus, write_run_state};
        let root = tempfile::tempdir().unwrap().keep();
        let root = crate::test_directory::TestDirectory::adopt(root);
        let abandoned = "2026-01-01T00-00-00-000Z";
        std::fs::create_dir_all(root.join(".supercov/work").join(abandoned)).unwrap();
        let state = RunState {
            id: abandoned.into(),
            pid: u32::MAX,
            root: root.display().to_string(),
            workspace: root.display().to_string(),
            started_at: "start".into(),
            updated_at: "update".into(),
            status: RunStateStatus::Testing,
            signal: None,
            error: None,
        };
        write_run_state(&root, &state).unwrap();
        let mut diagnostics = Vec::new();
        let refused = run_direct_dart(&request(&root, &["dart", "test"]), &mut diagnostics);
        let refused = refused.unwrap_err();
        assert!(
            refused.starts_with("no Dart source files were found to measure"),
            "{refused}"
        );
        let said = String::from_utf8(diagnostics).unwrap();
        let recovered = format!("[supercov] recovered abandoned run(s): {abandoned}\n");
        assert_eq!(said, recovered);
    }

    #[test]
    fn a_project_s_packages_are_resolved_by_flutter_where_it_uses_it() {
        let root = tempfile::tempdir().unwrap().keep();
        let root = crate::test_directory::TestDirectory::adopt(root);
        for (depends, says) in [
            ("path: ^1.9.0", "dart pub get"),
            ("flutter:\n    sdk: flutter", "flutter pub get"),
        ] {
            let pubspec = format!("name: a\ndependencies:\n  {depends}\n");
            std::fs::write(root.join("pubspec.yaml"), pubspec).unwrap();
            let files = crate::dart_project::discover_dart_files(&root, false).unwrap();
            assert_eq!(resolver(&files), says);
        }
    }

    #[test]
    fn files_that_were_not_read_are_told_of_by_reason() {
        let files = [("a.dart", "x"), ("b.dart", "y"), ("c.dart", "x")];
        let files = files.map(|(file, reason)| (file.to_owned(), reason.to_owned()));
        assert_eq!(
            describe_unmeasured(&files),
            [
                "[supercov] could not measure a.dart and 1 more: x",
                "[supercov] could not measure b.dart: y",
            ]
        );
    }

    #[test]
    fn a_run_that_recorded_nothing_says_why_it_may_have() {
        for (command, exit_code, says) in [
            ("dart test -p chrome", 0, "tests on `chrome` are compiled"),
            ("dart test --platform=vm,node", 1, "tests on `node` are"),
            ("dart test", 0, "though the command passed"),
            ("flutter test", 65, "the test command exited 65 before any"),
        ] {
            let said = nothing_recorded(command, exit_code);
            assert!(said.contains(says), "{command}: {said}");
        }
    }
}
