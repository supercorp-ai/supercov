//! Public, isolated C# coverage run lifecycle.
//!
//! The user's command runs in a copy of the project, unchanged, and builds
//! what it tests as it always does. An environment variable has each project
//! of that build compiled by Supercov, which puts probes in the project's own
//! code and tells its test frameworks to say when a test starts and ends
//! (`crate::csharp_tools`, `runtime/csharp`). No source is rewritten.
//!
//! What the last run built is moved into the next run's copy, so that only
//! what changed is built again.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::coverage_report::CoverageManifest;
use crate::csharp_evidence::{
    csharp_coverage_model, csharp_declaration, name_kinds, read_csharp_evidence,
};
use crate::csharp_map::{Build, Measured, measured, read_builds};
use crate::csharp_project::{CSharpFiles, csharp_integrity_inputs, discover_csharp_files};
use crate::csharp_tools::{ALONE_VARIABLE, SERVER_VARIABLE, Service, TARGETS, joined_one_way};
use crate::fault_fs as fs;
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{FrontendIntegrityInputs, create_explicit_run_integrity};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_scratch_tree_deferred, remove_stored_tree_deferred,
};
use crate::orchestration::{
    ExecutionPhase, ExecutionPlan, ExecutionResult, OrchestrationError, PhaseKind, execute_plan,
};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings};
use crate::source_discovery::{
    ExplicitSourceRoots, configured_source_roots, fold_roots_into_configuration,
};
use crate::workspace::{
    Asked, CommandOutputs, cached_workspace_path, canonicalize_simplified, console_names,
    describe_command_outputs, keep_times, recover_cached_workspace, replace_workspace_as_asked,
    sync_outputs_of, workspace_output_baseline,
};

/// What builds of the copy leave for each other: which numbers their probes
/// have, and what the last of them was of.
pub(crate) const STATE: &str = ".supercov/csharp";

/// The file every project of a build imports after Microsoft's own, where
/// this variable names one.
const IMPORTED: &str = "CustomAfterMicrosoftCommonTargets";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectCSharpRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// Supercov's own program, which builds start in the compiler's place.
    pub program: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectCSharpRunResult {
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
pub fn current_csharp_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    // fault-site: csharp-run.current-csharp-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = discover_csharp_files(&root)?;
    integrity_of(&root, &files, command, source_roots)
}

fn integrity_of(
    root: &Path,
    files: &CSharpFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut inputs = csharp_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    create_explicit_run_integrity(root, &inputs, &FrontendIntegrityInputs::embedded_csharp())
        .map_err(|error| error.to_string())
}

fn said(path: &Path) -> impl Fn(std::io::Error) -> String {
    let path = path.display().to_string();
    move |error| format!("{path}: {error}")
}

/// Copies the project, and gives the copy what the last run built in its own.
fn copied(root: &Path, lock: &ProjectLock, files: &CSharpFiles) -> Result<(), String> {
    // .NET projects keep what they build with, and some their sources, in
    // directories that are a build's output elsewhere.
    let own = files.sources.iter().chain(&files.tests);
    let kept = own.filter_map(|file| file.split_once('/'));
    let kept = kept.map(|(directory, _)| directory);
    let kept = kept.chain(["build", "dist"]).collect::<BTreeSet<_>>();
    let asked = Asked {
        linked: &[],
        kept: &kept.into_iter().collect::<Vec<_>>(),
    };
    let (workspace, replaced) = replace_workspace_as_asked(root, lock, &[], &files.outputs, asked)
        .map_err(|error| error.to_string())?;
    let Some(replaced) = replaced else {
        return Ok(());
    };
    // A build compiles what is newer than what it made: what is as it was
    // keeps the time it had. What was built comes after, times and all.
    keep_times(&replaced, &workspace);
    let outputs = crate::csharp_project::outputs_of(&replaced);
    let _ = workspace.join(STATE).parent().map(fs::create_dir_all);
    let outputs = outputs.iter().map(String::as_str).chain([STATE]);
    outputs.for_each(|output| {
        // What cannot be moved is built again, and what is of a project that
        // has gone has no directory here to be moved to.
        let _ = fs::rename(replaced.join(output), workspace.join(output));
    });
    // fault-site: csharp-run.copied
    remove_scratch_tree_deferred(root, &replaced)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// Readies the numbers that the copy's builds give their probes.
///
/// A project keeps its numbers from build to build, and one that outgrew them
/// takes new ones: once most of those given are nobody's any more, every
/// project is numbered again.
fn number(state: &Path) -> Result<(), String> {
    // A new number for each time all of them were given out anew.
    let stamp = state.join("stamp");
    let known = fs::read_to_string(&stamp).unwrap_or_default();
    let version = crate::csharp_tools::version();
    let of = |generation: u32| format!("{version} {generation}");
    let generation = known.strip_prefix(&version).map(str::trim);
    let generation = generation.and_then(|generation| generation.parse::<u32>().ok());
    let given = fs::read_to_string(state.join("given")).unwrap_or_default();
    let projects = given.lines().filter_map(|line| line.split_once(' '));
    let projects = projects.map(|(size, project)| (project, size.parse().unwrap_or_default()));
    // The last a project was given are those it has.
    let projects = projects.collect::<std::collections::BTreeMap<&str, u64>>();
    let live = projects
        .iter()
        .filter(|(project, _)| Path::new(project).is_file());
    let live = live.map(|(_, size)| size).sum::<u64>();
    let last = fs::read_to_string(state.join("probes")).unwrap_or_default();
    let last = last.trim().parse::<u64>().unwrap_or_default();
    let generation = match generation {
        Some(generation) if last <= 2 * live + 100_000 => {
            // The file is something every project was compiled with: written
            // again it would have each of them compiled again.
            debug_assert_eq!(known, of(generation));
            return Ok(());
        }
        generation => generation.unwrap_or_default() + 1,
    };
    // fault-site: csharp-run.number.create-dir-all
    fs::create_dir_all(state).map_err(said(state))?;
    for (name, content) in [("given", ""), ("probes", "0"), ("stamp", &of(generation))] {
        let file = state.join(name);
        // fault-site: csharp-run.number.write
        fs::write(&file, content).map_err(said(&file))?;
    }
    Ok(())
}

/// The environment without what another run of Supercov put there: a test of
/// Supercov's own runs in a build of one.
pub(crate) fn inherited(run_id: &str) -> Vec<(OsString, OsString)> {
    let others = |name: &OsString| {
        name.to_string_lossy().starts_with("SUPERCOV_CSHARP_") || name == IMPORTED
    };
    let kept = std::env::vars_os().filter(|(name, _)| !others(name));
    crate::rust_runtime::measured_environment(kept, None, run_id)
}

/// The variables a build finds Supercov by: `copy` is where the project at
/// `root` is copied to, and `run` where the run keeps its files.
fn environment(
    request: &DirectCSharpRunRequest,
    service: &Service,
    root: &Path,
    copy: &Path,
    run: &Path,
    alone: bool,
) -> Vec<(OsString, OsString)> {
    let mut environment = inherited(&request.run_id);
    // One that the project has already is imported by ours.
    let imported = std::env::vars_os().find(|(name, value)| {
        name == IMPORTED && !Path::new(value).ends_with(TARGETS) && !value.is_empty()
    });
    environment.extend(imported.map(|(_, file)| ("SUPERCOV_CSHARP_AFTER".into(), file)));
    let directory = |path: &Path| {
        let mut directory = path.as_os_str().to_owned();
        directory.push(std::path::MAIN_SEPARATOR_STR);
        directory
    };
    environment.extend([
        (IMPORTED.into(), service.home().join(TARGETS).into()),
        (
            "SUPERCOV_CSHARP_CLIENT".into(),
            request.program.clone().into(),
        ),
        ("SUPERCOV_CSHARP_COPY".into(), directory(copy)),
        ("SUPERCOV_CSHARP_ORIGINAL".into(), directory(root)),
        ("SUPERCOV_CSHARP_RUN".into(), run.into()),
        (SERVER_VARIABLE.into(), service.name().into()),
        (ALONE_VARIABLE.into(), alone.to_string().into()),
        // MSBuild keeps processes for the next build, whoever's it is. A
        // run's end with it, and would take another run's build with them.
        ("MSBUILDDISABLENODEREUSE".into(), "1".into()),
    ]);
    environment
}

/// The test command in the copy, and what has to be built there before it.
fn planned(
    request: &DirectCSharpRunRequest,
    root: &Path,
    copy: &Path,
    run: &Path,
    environment: Vec<(OsString, OsString)>,
    diagnostics: &mut dyn Write,
) -> ExecutionPlan {
    let names = console_names(root, copy);
    let command = |words: &[String]| CommandSpec {
        program: words[0].clone().into(),
        arguments: words[1..].iter().map(OsString::from).collect(),
        cwd: copy.to_owned(),
        environment: Some(environment.clone()),
        captured_output: None,
        keep_failed_output: false,
        console: Some(names.clone()),
    };
    let builds = crate::csharp_command::builds_before(root, &request.command);
    let preparation = builds.iter().map(|build| {
        let _ = writeln!(
            diagnostics,
            "[supercov] the test command takes the project for built, and its copy is not: running `{}` first",
            build.join(" ")
        );
        ExecutionPhase {
            name: "build".into(),
            kind: PhaseKind::Build,
            command: CommandSpec {
                captured_output: Some(run.join("build.log")),
                ..command(build)
            },
        }
    });
    let test = if crate::csharp_mutants::was_small(copy) {
        crate::csharp_command::in_one_process(root, &request.command)
    } else {
        request.command.clone()
    };
    ExecutionPlan {
        preparation: preparation.collect(),
        test: ExecutionPhase {
            name: "test".into(),
            kind: PhaseKind::Test,
            command: command(&test),
        },
    }
}

/// Where a copy has what it was built of last.
fn built_note(copy: &Path) -> PathBuf {
    copy.join(STATE).join("built")
}

/// A copy of the project with all that its tests run, as a measured run
/// leaves it.
pub(crate) struct BuiltCopy {
    pub(crate) copy: PathBuf,
    pub(crate) service: Service,
    pub(crate) builds: Vec<Build>,
}

/// What came of a command, unless a signal to Supercov ended it.
fn uninterrupted(execution: ExecutionResult) -> Result<ExecutionResult, String> {
    match execution.interrupted_signal {
        Some(signal) => Err(format!(
            "the test command was interrupted by {}",
            signal.name()
        )),
        None => Ok(execution),
    }
}

/// The copy the last run left, where it is of the project as it is. Any other
/// is made that by running the test command in it, which nothing is recorded
/// of: only the command knows how to build what it tests.
pub(crate) fn built_copy(
    request: &DirectCSharpRunRequest,
    lock: &ProjectLock,
    run: &Path,
    diagnostics: &mut dyn Write,
) -> Result<BuiltCopy, String> {
    let root = &request.root;
    recover_cached_workspace(root, lock).map_err(|error| error.to_string())?;
    let files = discover_csharp_files(root)?;
    let source_roots = configured_source_roots(&std::env::vars().collect());
    let integrity = integrity_of(root, &files, &request.command, source_roots.as_deref())?;
    let integrity = serde_json::to_string(&integrity).expect("plain data serializes");
    let copy = joined_one_way(&cached_workspace_path(root, lock));
    ["evidence", "projects"].iter().try_for_each(|directory| {
        let directory = run.join(directory);
        // fault-site: csharp-run.built-copy.create-dir-all
        fs::create_dir_all(&directory).map_err(said(&directory))
    })?;
    let service = Service::start(root, &copy, run)?;
    if fs::read_to_string(built_note(&copy)).is_ok_and(|last| last == integrity) {
        let builds = crate::csharp_mutants::noted_builds(&copy)?;
        return Ok(BuiltCopy {
            copy,
            service,
            builds,
        });
    }
    let _ = writeln!(
        diagnostics,
        "[supercov] the copy of the project is not built as it is now: running `{}` in it",
        request.command.join(" ")
    );
    service.prepare();
    copied(root, lock, &files)?;
    number(&copy.join(STATE))?;
    crate::workspace::keep_supercov_out_of_scans(&copy);
    let environment = environment(request, &service, root, &copy, run, files.alone);
    let mut plan = planned(request, root, &copy, run, environment, diagnostics);
    plan.test.command.captured_output = Some(run.join("test.log"));
    let execution = SupervisionOptions::from_environment()
        .map_err(OrchestrationError::from)
        .and_then(|options| execute_plan(&plan, options, diagnostics, |_, _| Ok(())))
        .map_err(|error| error.to_string())
        .and_then(uninterrupted)?;
    let builds = read_builds(run)?;
    if execution.exit_code == 0 {
        // Best effort: without either the next pass builds it again.
        let _ = crate::csharp_mutants::note_maps(&copy, &builds);
        let _ = fs::write(built_note(&copy), &integrity);
    }
    Ok(BuiltCopy {
        copy,
        service,
        builds,
    })
}

pub fn run_direct_csharp(
    request: &DirectCSharpRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectCSharpRunResult, String> {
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
    let run = joined_one_way(&work_directory.join("csharp"));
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
        let files = discover_csharp_files(&root)?;
        let paths = csharp_integrity_inputs(&files, &request.command).assertion_paths();
        let source_inputs = crate::source_capture::capture(&root, "csharp", paths)?;
        let integrity = integrity_of(&root, &files, &request.command, source_roots.as_deref())?;
        if files.sources.is_empty() {
            return Err(nothing_to_measure(&files).into());
        }

        let workspace_started = Instant::now();
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        for directory in ["evidence", "projects"] {
            let directory = run.join(directory);
            // fault-site: csharp-run.create-dir-all
            fs::create_dir_all(&directory).map_err(said(&directory))?;
        }
        let workspace = joined_one_way(&cached_workspace_path(&root, &lock));
        let service = Service::start(&root, &workspace, &run)?;
        // The last build was of the same files, and there is nothing to
        // compile: what compiles starts if a build asks for it all the same.
        let inputs = serde_json::to_string(&integrity).expect("plain data serializes");
        let is_built = fs::read_to_string(built_note(&workspace)).is_ok_and(|last| last == inputs);
        if !is_built {
            service.prepare();
        }
        copied(&root, &lock, &files)?;
        number(&workspace.join(STATE))?;
        crate::workspace::keep_supercov_out_of_scans(&workspace);
        let workspace_preparation_ms = elapsed_ms(workspace_started);

        let roots = ExplicitSourceRoots::from_environment_in(&root, &workspace, &ambient)
            .map_err(|error| error.to_string())?;
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected C#; instrumenting {} source file(s) in isolated workspace {}",
            files.sources.len(),
            workspace.display()
        );

        let environment = environment(request, &service, &root, &workspace, &run, files.alone);
        let plan = planned(request, &root, &workspace, &run, environment, diagnostics);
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
        let built = execution.phases.iter();
        let built = built.filter(|phase| phase.kind == PhaseKind::Build);
        let instrumented_build_ms = built.map(|phase| phase.duration_ms).sum::<u64>() as f64;
        let test_command_ms = (commands_ms - instrumented_build_ms).max(0.0);
        let outputs = sync_outputs_of(
            CommandOutputs::CSharp,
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
        let execution =
            uninterrupted(execution).map_err(|why| format!("{why}; no run was published"))?;
        let exit_code = execution.exit_code;

        let publication_started = Instant::now();
        let trouble = service.trouble();
        let (builds, recorded) = crate::threads::both(
            || read_builds(&run),
            || read_csharp_evidence(&run.join("evidence")),
        );
        let (builds, recorded) = (builds?, recorded?);
        // Best effort: without it the run's mutants are not listed later.
        let _ = crate::csharp_mutants::note_maps(&workspace, &builds);
        let measured = measured(
            &workspace,
            &builds,
            &recorded.reached,
            files,
            roots.as_ref(),
            &trouble,
        )?;
        for (project, why) in &measured.said {
            let _ = writeln!(diagnostics, "[supercov] {project}: {why}");
        }
        let recorded = recorded.assemble(&measured, exit_code);
        if recorded.evidence.tests.is_empty() {
            let as_it_is = trouble.len();
            return Err(nothing_recorded(&builds, as_it_is, &measured, exit_code));
        }
        kept.replace(Some(run.join("evidence")));
        // Best effort: without it the next run is ready to compile.
        let _ = fs::write(built_note(&workspace), &inputs);
        let mut published = build_frontend_run(OwnedRunInputs {
            declaration: csharp_declaration(),
            manifest: &measured.manifest,
            probes: &measured.probes,
            evidence: &recorded.evidence,
            outcomes: &recorded.outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: csharp_coverage_model(),
        });
        name_kinds(&mut published.request.raw_results);
        // Before anything is written: a run that cannot be read back is not
        // a run.
        validate_frontend_report_request(&published.declaration, &published.request)
            .map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
        let mut entries = published.archive_entries();
        if crate::go_run::mutants_requested() {
            let points = points_of(&measured.manifest);
            let listed = crate::csharp_mutants::list(&service, &workspace, &builds, &points)?;
            entries.push(crate::csharp_mutants::entry(listed));
        }
        drop(service);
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
        // fault-site: csharp-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        let tests = recorded.outcomes.iter().filter(|outcome| !outcome.setup);
        let result = DirectCSharpRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: tests.count(),
            source_files: measured.sources.len(),
            metadata,
        };
        // The process that made them ends here.
        std::mem::forget((builds, measured, recorded, published));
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

/// The points of each file, which say whether a build of it is the run's.
fn points_of(manifest: &CoverageManifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut points = BTreeMap::<_, BTreeSet<_>>::new();
    manifest.points.iter().for_each(|point| {
        let ids = points.entry(point.file.clone()).or_default();
        ids.insert(point.id.clone());
    });
    for branch in &manifest.branches {
        let ids = points.entry(branch.file.clone()).or_default();
        ids.extend(branch.alternatives.iter().map(|arm| arm.id.clone()));
    }
    points
}

/// Why a project has no source that Supercov measures.
fn nothing_to_measure(files: &CSharpFiles) -> &'static str {
    let has = |language: &str| {
        let mut extensions = files.dependency_files.iter().map(|file| file.extension());
        extensions.any(|extension| extension.is_some_and(|it| it.eq_ignore_ascii_case(language)))
    };
    if !has("csproj") && (has("fsproj") || has("vbproj")) {
        return "Supercov measures C#, and the .NET projects here are F#'s or Visual Basic's";
    }
    "no C# source files were found to measure: every one here is a test, generated, or beside the product. Name the directories that hold your own code in SUPERCOV_SOURCE_ROOTS"
}

/// Why a command that ran left nothing to publish: `builds` are the projects
/// that were compiled with probes, and `as_it_is` how many could not be.
fn nothing_recorded(
    builds: &[Build],
    as_it_is: usize,
    measured: &Measured,
    exit_code: i32,
) -> String {
    if exit_code != 0 {
        return format!(
            "the test command exited {exit_code} before any test reported an outcome; its own output above says why, and no run was published"
        );
    }
    // The tests' own project may have been.
    if measured.sources.is_empty() && as_it_is > 0 {
        return "no project that Supercov measures could be compiled with probes; no run was published".into();
    }
    if builds.is_empty() {
        return "no C# project was built in Supercov's copy of the project, so nothing was measured, though the command passed. A command that tests what is built already, or in a container, does not test the copy: have it build what it tests, or run Supercov in the container; no run was published".into();
    }
    if measured.sources.is_empty() {
        return format!(
            "the command built {} project(s), and none has source files that Supercov measures; no run was published",
            builds.len()
        );
    }
    "no C# test recorded evidence, though the command passed: it ran none of the source files Supercov measures; no run was published".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{RunState, RunStateStatus, write_run_state};
    use crate::test_directory::TestDirectory;

    fn directory() -> TestDirectory {
        TestDirectory::adopt(tempfile::tempdir().unwrap().keep())
    }

    fn request(root: &Path, command: &[&str]) -> DirectCSharpRunRequest {
        DirectCSharpRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            program: "supercov".into(),
        }
    }

    #[test]
    fn the_list_can_use_the_null_arm_that_was_measured() {
        let manifest = serde_json::from_value(serde_json::json!({
            "points": [], "decisions": [],
            "branches": [{
                "id": "b", "file": "Shop.cs", "line": 1, "column": 1,
                "kind": "logical-value", "source": "x ?? 0",
                "alternatives": [{"id": "b:null", "label": "null"}]
            }]
        }))
        .unwrap();
        assert!(points_of(&manifest)["Shop.cs"].contains("b:null"));
    }

    #[test]
    fn a_csharp_run_refuses_an_empty_command() {
        let root = directory().join("never-created");
        let error = run_direct_csharp(&request(&root, &[]), &mut Vec::new()).unwrap_err();
        assert_eq!(error, "test command must not be empty");
        assert!(!root.exists());
    }

    #[test]
    fn a_csharp_run_recovers_one_that_was_abandoned() {
        let root = directory();
        fs::write(root.join("Shop.cs"), "class Shop;\n").unwrap();
        // A run whose process died before it cleaned up.
        let abandoned = "2026-01-01T00-00-00-000Z";
        fs::create_dir_all(root.join(".supercov/work").join(abandoned)).unwrap();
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
        let mut said = Vec::new();
        let command = ["git", "no-such-command"];
        let error = run_direct_csharp(&request(&root, &command), &mut said).unwrap_err();
        assert!(
            error.contains("exited 1 before any test reported an outcome"),
            "{error}"
        );
        let said = String::from_utf8(said).unwrap();
        assert!(
            said.contains(&format!("recovered abandoned run(s): {abandoned}")),
            "{said}"
        );
    }

    /// Projects keep their numbers until most of those given are nobody's.
    #[test]
    fn every_project_is_numbered_again_once_most_numbers_are_nobody_s() {
        let state = directory();
        let read = |name: &str| fs::read_to_string(state.join(name)).unwrap();
        let generation = || read("stamp").rsplit_once(' ').unwrap().1.to_owned();
        number(&state).unwrap();
        assert_eq!((read("probes"), generation()), ("0".into(), "1".into()));
        // It grew from 5 to 10, and another project has gone.
        let project = state.join("Shop.csproj");
        fs::write(&project, "").unwrap();
        let project = project.display();
        let given = format!("5 {project}\n900 /gone.csproj\n10 {project}\n");
        fs::write(state.join("given"), &given).unwrap();
        fs::write(state.join("probes"), "100020").unwrap();
        number(&state).unwrap();
        assert_eq!((read("given"), generation()), (given, "1".into()));
        fs::write(state.join("probes"), "100021").unwrap();
        number(&state).unwrap();
        assert_eq!((read("given"), generation()), (String::new(), "2".into()));
        assert_eq!(read("probes"), "0");
    }
}
