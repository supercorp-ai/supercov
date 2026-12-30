//! Public, isolated PHP coverage run lifecycle.
//!
//! The probes are in the project's own sources, so the run copies the project
//! and has the user's command run in the copy, as it is: PHPUnit, Pest or
//! whatever else it starts is the project's own, and is told of Supercov by
//! the autoloader it loads (`crate::php_workspace`).
//!
//! Each PHP process writes what it reached to a file of its own, and the run
//! puts them together once the command has ended.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::coverage_report::CoverageManifest;
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{FrontendIntegrityInputs, create_explicit_run_integrity};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_stored_tree_deferred,
};
use crate::orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::php_evidence::{name_kinds, php_coverage_model, php_declaration, read_php_evidence};
use crate::php_project::{
    PhpFiles, RUNTIME, discover_php_files, php_integrity_inputs, read_php_project,
};
use crate::php_workspace::Purpose;
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::project_discovery::expanded_command;
use crate::run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings};
use crate::source_discovery::{
    ExplicitSourceRoots, configured_source_roots, fold_roots_into_configuration,
};
use crate::workspace::{
    Asked, CommandOutputs, canonicalize_simplified, console_names, describe_command_outputs,
    prepare_workspace_as_asked, recover_cached_workspace, sync_outputs_of,
    workspace_output_baseline,
};

/// Names whose work a process does (`runtime/php/supercov_runtime.php`).
const TEST_VARIABLE: &str = "SUPERCOV_PHP_TEST";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPhpRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectPhpRunResult {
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
pub fn current_php_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    // fault-site: php-run.current-php-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = discovered(&root, command, source_roots)?;
    integrity_of(&root, &files, command, source_roots)
}

fn discovered(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<PhpFiles, String> {
    let written = expanded_command(root, command);
    discover_php_files(root, &written, source_roots.is_some())
}

fn integrity_of(
    root: &Path,
    files: &PhpFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut inputs = php_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    create_explicit_run_integrity(root, &inputs, &FrontendIntegrityInputs::embedded_php())
        .map_err(|error| error.to_string())
}

/// What the copy has otherwise than another language's: PHP keeps source in
/// directories that are a build's output elsewhere, and Composer's packages
/// are linked, for there may be tens of thousands of files in them.
fn copied(files: &PhpFiles) -> (Vec<String>, Vec<&str>) {
    let own = files.sources.iter().chain(&files.tests);
    let kept = own.filter_map(|file| Some(file.split_once('/')?.0));
    let kept = kept.chain(["build", "dist"]).collect::<BTreeSet<_>>();
    let linked = files.vendors.iter().chain(&files.installed);
    (linked.cloned().collect(), kept.into_iter().collect())
}

/// The files a pass that runs a run's mutants has to do with.
pub(crate) fn files_of_a_pass(root: &Path, command: &[String]) -> Result<PhpFiles, String> {
    let ambient = std::env::vars().collect::<BTreeMap<_, _>>();
    let source_roots = configured_source_roots(&ambient);
    discovered(root, command, source_roots.as_deref())
}

/// A copy of the project in `directory` for such a pass, and the ways to say
/// where it is.
pub(crate) fn copy_for_a_pass(
    root: &Path,
    directory: &Path,
    files: &PhpFiles,
) -> Result<(PathBuf, Vec<(String, String)>), String> {
    let (linked, kept) = copied(files);
    let asked = Asked {
        linked: &linked,
        kept: &kept,
    };
    let workspace =
        crate::workspace::copy_into(root, directory, asked).map_err(|error| error.to_string())?;
    let places = console_names(root, &workspace).places;
    Ok((workspace, places))
}

pub fn run_direct_php(
    request: &DirectPhpRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectPhpRunResult, String> {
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
    // Where the processes wrote, once the tests were measured: a run that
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
        let ambient = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
        let source_roots = configured_source_roots(&ambient);
        let files = discovered(&root, &request.command, source_roots.as_deref())?;
        let paths = php_integrity_inputs(&files, &request.command).assertion_paths();

        let workspace_started = Instant::now();
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        let (linked, kept) = copied(&files);
        let asked = Asked {
            linked: &linked,
            kept: &kept,
        };
        // The copy is most of this, and nothing else needs it: the sources are
        // read, fingerprinted and parsed where they are meanwhile.
        let (read, copied) = crate::threads::both(
            || {
                let (captured, integrity) = crate::threads::both(
                    || crate::source_capture::capture(&root, "php", paths),
                    || integrity_of(&root, &files, &request.command, source_roots.as_deref()),
                );
                let roots = ExplicitSourceRoots::from_environment_in(&root, &root, &ambient)
                    .map_err(|error| error.to_string())?;
                let project = read_php_project(&root, files.clone(), roots.as_ref())?;
                Ok::<_, String>((captured?, integrity?, project))
            },
            || {
                let copied = prepare_workspace_as_asked(&root, &lock, asked);
                (copied, elapsed_ms(workspace_started))
            },
        );
        let (workspace, workspace_preparation_ms) = copied;
        let workspace = workspace.map_err(|error| error.to_string())?;
        let (source_inputs, integrity, project) = read?;
        let mut project = project.written_for(&workspace);
        for (file, reason) in &project.unparseable {
            let _ = writeln!(
                diagnostics,
                "[supercov] could not parse {file}: {reason}; it carries no obligations"
            );
        }
        if project.instrumented.is_empty() {
            return Err(format!(
                "none of the {} PHP source file(s) could be parsed, so the run would measure nothing",
                project.unparseable.len()
            ));
        }
        let names = console_names(&root, &workspace);
        crate::php_workspace::furnish(
            &root,
            &workspace,
            &project.files,
            &project.instrumented,
            Purpose::Coverage,
            &names.places,
        )?;
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected PHP; instrumenting {} source file(s) in isolated workspace {}",
            project.instrumented.len(),
            workspace.display()
        );

        let places = names.places.clone();
        let test_started = Instant::now();
        // One that Supercov's own PHP tests run in has a test of its own.
        let inherited = std::env::vars_os().filter(|(name, _)| name != TEST_VARIABLE);
        let environment =
            crate::rust_runtime::measured_environment(inherited, None, &request.run_id);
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
        let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
            .map_err(|error| error.to_string())?;
        let test_command_ms = elapsed_ms(test_started);
        let exit_code = execution.exit_code;
        let publication_started = Instant::now();
        let directory = workspace.join(RUNTIME).join("evidence");
        // The output walk leaves .supercov alone. Read the PHP record there
        // while copying what the command wrote back to the project.
        let (outputs, recorded) = crate::threads::both(
            || {
                let rewritten = project.instrumented.iter().map(|(file, _)| file.into());
                sync_outputs_of(
                    CommandOutputs::Php,
                    &root,
                    &workspace,
                    &before,
                    &rewritten.collect(),
                )
            },
            || {
                if let Some(signal) = execution.interrupted_signal {
                    return Err(format!(
                        "the test command was interrupted by {}; no run was published",
                        signal.name()
                    ));
                }
                read_php_evidence(&directory, &project, &places, exit_code)
            },
        );
        let outputs = outputs.map_err(|error| error.to_string())?;
        for line in describe_command_outputs(&outputs) {
            let _ = writeln!(diagnostics, "{line}");
        }
        let recorded = recorded?;
        if recorded.evidence.tests.is_empty() {
            let command = expanded_command(&root, &request.command);
            return Err(nothing_recorded(&command, exit_code));
        }
        measured.replace(Some(directory));
        let limitation = recorded.limitation.clone();
        project.manifest.limitations.extend(limitation);
        let mut run = build_frontend_run(OwnedRunInputs {
            declaration: php_declaration(),
            manifest: &project.manifest,
            probes: &project.probes,
            evidence: &recorded.evidence,
            outcomes: &recorded.outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: php_coverage_model(),
        });
        name_kinds(&mut run.request.raw_results);
        // Before anything is written: a run that cannot be read back is not
        // a run.
        validate_frontend_report_request(&run.declaration, &run.request)
            .map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let mut entries = run.archive_entries();
        // `SUPERCOV_MUTANTS=1`, as `supercov mutants` measures.
        if crate::go_run::mutants_requested() {
            let listed = crate::php_mutants::list_mutants(&root, &points_of(&project.manifest));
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
        // fault-site: php-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        let tests = recorded.outcomes.iter().filter(|outcome| !outcome.setup);
        let result = DirectPhpRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: tests.count(),
            source_files: project.instrumented.len(),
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

/// Each measured file's points, by which its mutants are listed.
fn points_of(manifest: &CoverageManifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut points = BTreeMap::<String, BTreeSet<String>>::new();
    manifest.points.iter().for_each(|point| {
        let ids = points.entry(point.file.clone()).or_default();
        ids.insert(point.id.clone());
    });
    points
}

/// Why a command that ran left nothing to publish.
fn nothing_recorded(command: &str, exit_code: i32) -> String {
    let container = command.split(['/', ' ']).find(|word| {
        matches!(
            *word,
            "ddev" | "docker" | "docker-compose" | "lando" | "podman" | "sail"
        )
    });
    if let Some(container) = container {
        return format!(
            "no PHP test recorded evidence (the command exited {exit_code}): `{container}` runs PHP in a container, which has the project and not Supercov's copy of it. Run Supercov in the container instead; no run was published"
        );
    }
    if exit_code == 0 {
        return "no PHP test recorded evidence, though the command passed: it ran none of the source files Supercov measures; no run was published".into();
    }
    format!(
        "the test command exited {exit_code} before any test reported an outcome; its own output above says why, and no run was published"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(root: &Path, command: &[&str]) -> DirectPhpRunRequest {
        DirectPhpRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "run_of_this_test".into(),
            started_at: "2026-12-26T00:00:00.000Z".into(),
        }
    }

    #[test]
    fn a_run_refuses_an_empty_command() {
        let refused = run_direct_php(&request(Path::new("nowhere"), &[]), &mut Vec::new());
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
        let refused = run_direct_php(&request(&root, &["phpunit"]), &mut diagnostics);
        let refused = refused.unwrap_err();
        assert!(
            refused.starts_with("no PHP source files were found to measure"),
            "{refused}"
        );
        let said = String::from_utf8(diagnostics).unwrap();
        let recovered = format!("[supercov] recovered abandoned run(s): {abandoned}\n");
        assert_eq!(said, recovered);
    }

    #[test]
    fn a_copy_keeps_the_directories_the_project_s_files_are_in() {
        let of = |files: &[&str]| files.iter().map(|file| (*file).to_owned()).collect();
        let files = PhpFiles {
            sources: of(&["a.php", "coverage/b.php", "src/c.php"]),
            tests: of(&["tests/d.php"]),
            vendors: of(&["vendor"]),
            installed: of(&["web/core"]),
            ..PhpFiles::default()
        };
        let (linked, kept) = copied(&files);
        assert_eq!(linked, ["vendor", "web/core"]);
        assert_eq!(kept, ["build", "coverage", "dist", "src", "tests"]);
    }

    #[test]
    fn a_run_that_recorded_nothing_says_why_it_may_have() {
        for (command, exit_code, says) in [
            (
                "./vendor/bin/sail test",
                0,
                "`sail` runs PHP in a container",
            ),
            (
                "docker compose exec app phpunit",
                1,
                "`docker` runs PHP in a container",
            ),
            ("phpunit", 0, "though the command passed"),
            ("phpunit", 2, "the test command exited 2 before any test"),
        ] {
            let said = nothing_recorded(command, exit_code);
            assert!(said.contains(says), "{command}: {said}");
        }
    }
}
