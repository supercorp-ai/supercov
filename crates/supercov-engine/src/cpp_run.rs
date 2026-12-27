//! Public, isolated C and C++ coverage run lifecycle.
//!
//! The probes are in the project's own sources, so the run copies the project
//! and builds it there: with the project's own build system, its settings and
//! its compiler, which is run by Supercov (`crate::cpp_compiler`). Then the
//! user's command runs in the copy as it is.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::cpp_build::{Says, builds, configured_in, environment, is_built, recording};
use crate::cpp_compiler::{Place, make_tools};
use crate::cpp_evidence::{
    CppRecorded, Declared, Naming, changes, cpp_coverage_model, cpp_declaration, credit, declared,
    everything, listed, name_kinds, of_automake, read_processes,
};
use crate::cpp_manifest::{Measured, compiled, measure};
use crate::cpp_mutants::{BuiltMutants, of_the_build};
use crate::cpp_project::{
    CppFiles, DROPPED, Dropped, State, cpp_integrity_inputs, discover_cpp_files,
    prepare_cpp_project,
};
use crate::cpp_strong::Again;
use crate::fault_fs as fs;
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{FrontendIntegrityInputs, create_explicit_run_integrity};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_scratch_tree_deferred, remove_stored_tree_deferred,
};
use crate::mutant_list::{CandidateMutant, MutantsFile};
use crate::orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::process_supervision::{CommandSpec, SupervisionOptions};
use crate::project_discovery::expanded_command;
use crate::run_store::{RawEvidenceMetadata, RunIntegrity, RunMetadata, RunTimings};
use crate::source_discovery::{
    ExplicitSourceRoots, configured_source_roots, fold_roots_into_configuration,
};
use crate::workspace::{
    Asked, CommandOutputs, cached_workspace_path, canonicalize_simplified, console_names,
    create_link, describe_command_outputs, hide_rewritten_files, keep_times,
    recover_cached_workspace, replace_workspace_with_times, sync_outputs_of,
    workspace_output_baseline,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectCppRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// This program, which stands in for the compiler.
    pub program: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectCppRunResult {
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

fn said(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The fingerprint a later query compares against the stored run.
pub fn current_cpp_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    // fault-site: cpp-run.current-cpp-integrity
    let root = canonicalize_simplified(root).map_err(said)?;
    let files = discover_cpp_files(&root, source_roots.is_some())?;
    integrity_of(&root, &files, command, source_roots)
}

fn integrity_of(
    root: &Path,
    files: &CppFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<RunIntegrity, String> {
    let mut inputs = cpp_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    create_explicit_run_integrity(root, &inputs, &FrontendIntegrityInputs::embedded_cpp())
        .map_err(said)
}

/// What the project's code and tests are.
pub(crate) fn digests_of(
    root: &Path,
    files: &CppFiles,
) -> Result<BTreeMap<String, String>, String> {
    let names = files.sources.iter().chain(&files.tests).collect::<Vec<_>>();
    let read = crate::threads::parallel_map(&names, |file| {
        // fault-site: cpp-run.digests-of
        let text = fs::read(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
        Ok(((*file).clone(), crate::cpp_project::digest(&text)))
    });
    read.into_iter().collect()
}

/// What lasts from one run of a copy to the next, beside it.
pub(crate) fn state_of(root: &Path, workspace: &Path) -> State {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let beside = workspace.parent().unwrap_or(workspace);
    State(beside.join(format!(".{name}.cpp")))
}

/// Every file below `at`, and every link to a file below `root`, by its path
/// from `root`, but for directories a build does not write in.
fn files_below(root: &Path, at: &Path, found: &mut Vec<PathBuf>) {
    // fault-site: cpp-run.files-below
    for entry in fs::read_dir(at).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        match entry.file_type() {
            Ok(kind)
                if kind.is_dir()
                    && !matches!(name.as_ref(), ".git" | ".supercov" | "node_modules") =>
            {
                files_below(root, &path, found);
            }
            // Libtool links to the libraries it makes. An environment of
            // Python's, for one, links to what is of the system.
            Ok(kind) if kind.is_file() || kind.is_symlink() && links_within(root, &path) => {
                found.extend(path.strip_prefix(root).ok().map(Path::to_owned));
            }
            _ => {}
        }
    }
}

fn links_within(root: &Path, link: &Path) -> bool {
    let target = crate::workspace::canonicalize_simplified(link);
    let root = crate::workspace::canonicalize_simplified(root);
    target.is_ok_and(|target| {
        target.is_file() && root.is_ok_and(|root| target.strip_prefix(root).is_ok())
    })
}

/// The files of the project that it was built into: in the copy they would
/// look up to date, and have no probes in them. One that somebody committed
/// is a part of the project.
fn built_files(root: &Path) -> BTreeSet<String> {
    let mut files = Vec::new();
    files_below(root, root, &mut files);
    let built = files.into_iter().filter(|file| is_built(&root.join(file)));
    let built = built.map(|file| file.to_string_lossy().replace('\\', "/"));
    let built = built.collect::<BTreeSet<_>>();
    if built.is_empty() {
        return built;
    }
    let committed = committed(root);
    built.difference(&committed).cloned().collect()
}

fn committed(root: &Path) -> BTreeSet<String> {
    use crate::fault_process::Launch;
    let listed = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .launch_output();
    let listed = listed.map(|output| output.stdout).unwrap_or_default();
    let files = String::from_utf8_lossy(&listed).into_owned();
    files.split('\0').map(str::to_owned).collect()
}

/// Has what a build wrote into the project, and nobody committed, name the copy
/// where it names the project: Autoconf writes the directory it was run in
/// into its makefiles, and `make check` would test the programs there.
fn name_the_copy(root: &Path, workspace: &Path) {
    let from = root.to_string_lossy();
    let shell = std::env::var("PWD").unwrap_or_default();
    // As the shell calls it, where that is by a link.
    let same = crate::workspace::canonicalize_simplified(Path::new(&shell));
    let from = [shell.as_str(), &from].map(|name| name.trim_end_matches('/').to_owned());
    let from = &from[usize::from(same.is_ok_and(|same| same != root))..];
    let committed = committed(root);
    let mut files = Vec::new();
    files_below(workspace, workspace, &mut files);
    files.retain(|file| !committed.contains(&*file.to_string_lossy().replace('\\', "/")));
    crate::threads::parallel_map(&files, |file| {
        let path = workspace.join(file);
        // fault-site: cpp-run.name-the-copy
        let bytes = fs::read(&path).unwrap_or_default();
        let mut from_it = from.iter().filter(|name| !name.is_empty());
        if !from_it.any(|name| memchr::memmem::find(&bytes, name.as_bytes()).is_some()) {
            return;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return;
        };
        let named = named(&text, from, &workspace.to_string_lossy());
        if named != text && !named.contains('\0') {
            // A build is not to take it for one that was edited.
            let _ = fs::metadata(&path).and_then(|metadata| {
                fs::write(&path, named)?;
                crate::workspace::give_time(&path, metadata.modified()?)
            });
        }
    });
}

/// `text` with the directory `to` for any of `from`, but where that is only
/// how the name of another begins, or names the copy already.
fn named(text: &str, from: &[String], to: &str) -> String {
    let mut named = String::new();
    let mut rest = text;
    let next = |rest: &str| {
        let found = from.iter().filter(|name| !name.is_empty());
        let found = found.filter_map(|name| Some((rest.find(name.as_str())?, name.len())));
        found.min_by_key(|(at, length)| (*at, usize::MAX - length))
    };
    while let Some((at, length)) = next(rest) {
        let (before, after) = (&rest[..at], &rest[at + length..]);
        let goes_on = |next: char| next.is_alphanumeric() || "-_.".contains(next);
        named.push_str(before);
        // `\.supercov/workspaces` on Windows, and `\\.supercov` in a string.
        let below = after.trim_start_matches(['/', '\\']);
        let ours = [".supercov/", ".supercov\\"];
        let kept = after.starts_with(goes_on) || ours.iter().any(|ours| below.starts_with(ours));
        named.push_str(if kept { &rest[at..at + length] } else { to });
        rest = after;
    }
    named.push_str(rest);
    named
}

/// A header that is kept compiled is for the options it was compiled with, and
/// those of a build with mutants are others.
fn forget_compiled_headers(workspace: &Path) {
    let mut files = Vec::new();
    files_below(workspace, workspace, &mut files);
    for file in files {
        if file
            .extension()
            .is_some_and(|ending| ending == "pch" || ending == "gch")
        {
            // fault-site: cpp-run.forget-compiled-headers
            let _ = fs::remove_file(workspace.join(file));
        }
    }
}

/// What of the last copy a build goes on from: the directories CMake built in
/// and, where the build is beside the sources, each file it made. `built` are
/// those of the project's own such build.
fn carried(
    root: &Path,
    previous: &Path,
    builds: &[String],
    current: bool,
    built: &BTreeSet<String>,
) -> Vec<PathBuf> {
    if !previous.is_dir() {
        return Vec::new();
    }
    let inside = builds.iter().filter(|build| !build.is_empty());
    let mut carried = inside.map(PathBuf::from).collect::<Vec<_>>();
    if !current {
        carried.clear();
    }
    let mut made = Vec::new();
    files_below(previous, previous, &mut made);
    let made = made.into_iter().filter(|file| {
        !builds
            .iter()
            .any(|build| !build.is_empty() && file.starts_with(build))
            && (built.contains(&file.to_string_lossy().replace('\\', "/"))
                || fs::symlink_metadata(root.join(file)).is_err())
            && is_built(&previous.join(file))
    });
    carried.extend(made.collect::<Vec<_>>());
    carried
}

/// What a run of the command in the copy has to know.
pub(crate) struct InCopy<'a> {
    pub(crate) root: &'a Path,
    pub(crate) command: &'a [String],
    pub(crate) run_id: &'a str,
    pub(crate) program: &'a Path,
    pub(crate) lock: &'a ProjectLock,
    /// Whether the copy has a switch for each mutant.
    pub(crate) mutates: bool,
    /// Whether what the command writes is put into the project.
    pub(crate) keeps_outputs: bool,
}

/// What it left.
pub(crate) struct RanInCopy {
    pub(crate) state: State,
    pub(crate) workspace: PathBuf,
    pub(crate) measured: Measured,
    pub(crate) recorded: CppRecorded,
    pub(crate) mutants: BTreeMap<String, Vec<CandidateMutant>>,
    pub(crate) exit_code: i32,
    ended: Instant,
    timings: RunTimings,
}

impl InCopy<'_> {
    /// Copies the project, builds it, and runs the command there.
    pub(crate) fn run(
        &self,
        files: CppFiles,
        diagnostics: &mut dyn Write,
        recorded_in: &std::cell::RefCell<Option<PathBuf>>,
    ) -> Result<RanInCopy, String> {
        let (root, lock) = (self.root, self.lock);
        let adapter_started = Instant::now();
        let ambient = std::env::vars().collect::<BTreeMap<_, _>>();
        let says = Says::of(root, &expanded_command(root, self.command));
        let needed = builds(root, &files, &says);

        let workspace_started = Instant::now();
        recover_cached_workspace(root, lock).map_err(said)?;
        let previous = cached_workspace_path(root, lock);
        let state = state_of(root, &previous);
        Again::forget(&state);
        let current = needed
            .iter()
            .all(|build| build.is_current(&state, root, &previous));
        // The project's own builds are of sources without probes.
        let mut left = built_files(root);
        let mut reused = carried(root, &previous, &configured_in(&previous), current, &left);
        // The copy a link is in is replaced: it is made again, not moved.
        let links = reused
            .extract_if(.., |path| previous.join(path).is_symlink())
            .filter_map(|link| {
                fs::read_link(previous.join(&link))
                    .ok()
                    .map(|to| (link, to))
            })
            .collect::<Vec<_>>();
        left.extend(
            files
                .builds
                .iter()
                .filter(|build| !build.is_empty())
                .cloned(),
        );
        left.extend(files.products.iter().cloned());
        left.extend(
            reused
                .iter()
                .map(|path| path.to_string_lossy().replace('\\', "/")),
        );
        if files.builds.iter().any(String::is_empty) {
            left.insert("CMakeCache.txt".into());
        }
        let own = files.sources.iter().chain(&files.tests).map(String::as_str);
        let settings = files
            .configuration_files
            .iter()
            .filter_map(|file| file.to_str());
        let kept = own
            .chain(settings)
            .filter_map(|file| Some(file.split_once('/')?.0));
        let kept = kept
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let asked = Asked {
            linked: &[],
            kept: &kept,
        };
        let (workspace, replaced) =
            replace_workspace_with_times(root, lock, &reused, &left, asked).map_err(said)?;
        for (link, to) in links {
            // fault-site: cpp-run.links
            let _ = create_link(&to, &workspace.join(link), false);
        }
        let workspace_preparation_ms = elapsed_ms(workspace_started);

        let roots =
            ExplicitSourceRoots::from_environment_in(root, &workspace, &ambient).map_err(said)?;
        let evidence = state.evidence();
        remove_scratch_tree_deferred(root, &evidence).map_err(said)?;
        // fault-site: cpp-run.evidence
        fs::create_dir_all(&evidence).map_err(said)?;
        let mut project =
            prepare_cpp_project(&workspace, &state, files, roots.as_ref(), self.mutates)?;
        name_the_copy(root, &workspace);
        if let Some(replaced) = replaced {
            if state.json::<BTreeMap<_, _>>("digests.json") != project.digests {
                wait_out(&state);
            }
            keep_times(&replaced, &workspace);
            remove_scratch_tree_deferred(root, &replaced).map_err(said)?;
        }
        hide_rewritten_files(&workspace, &project.rewritten);
        state.keep_json("digests.json", &project.digests)?;
        let place = Place {
            root: root.to_owned(),
            workspace: workspace.clone(),
            builds: needed.iter().map(|build| build.directory.clone()).collect(),
            mutates: self.mutates,
        };
        if state.json::<Place>("place.json").mutates != self.mutates {
            forget_compiled_headers(&workspace);
        }
        state.keep_json("place.json", &place)?;
        let paths = std::env::var_os("PATH").unwrap_or_default();
        make_tools(&state, self.program, &paths)?;
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        let _ = writeln!(
            diagnostics,
            "[supercov] detected C or C++; instrumenting {} source file(s) in isolated workspace {}",
            project.planned.len(),
            workspace.display()
        );

        let names = console_names(root, &workspace);
        let inherited =
            crate::rust_runtime::measured_environment(std::env::vars_os(), None, self.run_id);
        let environment = environment(&state, inherited);
        let command =
            |program: OsString, arguments: Vec<OsString>, captured: Option<PathBuf>| CommandSpec {
                program,
                arguments,
                cwd: workspace.clone(),
                environment: Some(environment.clone()),
                captured_output: captured,
                keep_failed_output: false,
                console: Some(names.clone()),
            };
        let mut preparation = Vec::new();
        for build in &needed {
            for step in build.steps(&state, root, &workspace, &says)? {
                let log = state
                    .0
                    .join(format!("{}-{}.log", step.name, preparation.len()));
                let _ = fs::remove_file(&log);
                let mut spec = command(step.program.into(), step.arguments, Some(log));
                let environment = spec.environment.get_or_insert_default();
                for (name, value) in step.settings {
                    if !environment.iter().any(|(known, _)| *known == name) {
                        environment.push((name, value));
                    }
                }
                preparation.push(ExecutionPhase {
                    name: step.name,
                    kind: PhaseKind::Build,
                    command: spec,
                });
            }
        }
        let test = self.command[1..].iter().map(OsString::from).collect();
        let mut test = command(self.command[0].clone().into(), test, None);
        test.environment
            .get_or_insert_default()
            .push(recording(&state));
        let plan = ExecutionPlan {
            preparation,
            test: ExecutionPhase {
                name: "test".into(),
                kind: PhaseKind::Test,
                command: test,
            },
        };
        let options = SupervisionOptions::from_environment().map_err(said)?;
        // What is in the copy now is Supercov's; what the command adds to
        // it or changes is the command's, and belongs in the project.
        let before = workspace_output_baseline(&workspace).map_err(said)?;
        let started = SystemTime::now();
        let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(())).map_err(said)?;
        let phases = execution.phases.iter();
        let prepared = phases.filter(|phase| phase.kind != PhaseKind::Test);
        let instrumented_build_ms = prepared.map(|phase| phase.duration_ms as f64).sum::<f64>();
        let tested = execution
            .phases
            .iter()
            .find(|phase| phase.kind == PhaseKind::Test);
        let test_command_ms = tested.map_or(0.0, |phase| phase.duration_ms as f64);
        let rewritten = project.rewritten.iter().map(PathBuf::from);
        if self.keeps_outputs {
            let outputs = sync_outputs_of(
                CommandOutputs::Cpp,
                root,
                &workspace,
                &before,
                &rewritten.collect(),
            )
            .map_err(said)?;
            for line in describe_command_outputs(&outputs) {
                let _ = writeln!(diagnostics, "{line}");
            }
        }
        if let Some(signal) = execution.interrupted_signal {
            return Err(format!(
                "the test command was interrupted by {}; no run was published",
                signal.name()
            ));
        }
        let exit_code = execution.exit_code;
        if tested.is_none() {
            return Err(format!(
                "the project does not build in Supercov's copy of it (cmake exited {exit_code}); its own output above says why, and no run was published"
            ));
        }

        let publication_started = Instant::now();
        let processes = read_processes(&evidence)?;
        if processes.is_empty() {
            return Err(nothing_recorded(&self.command.join(" "), exit_code));
        }
        recorded_in.replace(Some(evidence));
        let configured = configured_in(&workspace);
        let mut tests = Vec::new();
        for build in &configured {
            let log = workspace.join(build).join("Testing/Temporary/LastTest.log");
            // One of a run before this is not what ctest ran now.
            let written = fs::metadata(&log).and_then(|metadata| metadata.modified());
            if written.is_ok_and(|written| written >= started) {
                // fault-site: cpp-run.last-test-log
                let text = fs::read(&log).map_err(said)?;
                let mut ran = listed(&String::from_utf8_lossy(&text));
                let build = workspace.join(build);
                let told = declared_in(&build);
                for test in &mut ran {
                    test.told = told.get(&test.name).cloned().unwrap_or_default();
                    test.build.clone_from(&build);
                }
                tests.extend(ran);
            }
        }
        tests.extend(of_automake(&processes, &workspace));
        let ran = everything(&processes);
        let dropped = state.json::<Dropped>(DROPPED);
        let compiled = compiled(&state);
        let listed = if self.mutates {
            of_the_build(&state, &project, &compiled, &dropped)?
        } else {
            BuiltMutants::default()
        };
        let measured = measure(&mut project, &compiled, &dropped, &ran, roots.as_ref())?;
        if measured.files == 0 {
            return Err(
                "the command compiled none of the source files Supercov measures, so there is nothing to report; if it runs programs that were built before, have it build them; no run was published"
                    .into(),
            );
        }
        let files = [&project.files.tests[..], &project.files.sources].concat();
        let naming = Naming {
            workspace: &workspace,
            builds: &configured,
            files: &files,
            tests: project.files.tests.len(),
        };
        let mut recorded = credit(processes, tests, &naming, &measured, exit_code);
        if self.mutates {
            for program in &mut recorded.programs {
                // One that was not seen itself has none.
                if !program.environment.is_empty() {
                    program.environment = changes(&program.environment, &environment);
                }
            }
            // Nothing asks a run's record how to run its programs again.
            Again {
                command: self.command.to_vec(),
                digests: digests_of(root, &project.files)?,
                numbers: listed.numbers,
                programs: std::mem::take(&mut recorded.programs),
            }
            .keep(&state)?;
        }
        std::mem::forget(project);
        Ok(RanInCopy {
            state,
            workspace,
            measured,
            recorded,
            mutants: listed.mutants,
            exit_code,
            ended: publication_started,
            timings: RunTimings {
                initialization_ms: 0.0,
                workspace_preparation_ms,
                adapter_setup_ms,
                instrumented_build_ms,
                test_command_ms,
                evidence_publication_ms: 0.0,
            },
        })
    }
}

pub fn run_direct_cpp(
    request: &DirectCppRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectCppRunResult, String> {
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    let total_started = Instant::now();
    // fault-site: cpp-run.canonicalize
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let mut lock =
        ProjectLock::acquire(&root, &request.run_id, &request.started_at).map_err(said)?;
    let initialization_ms = elapsed_ms(total_started);
    let work_directory = root.join(".supercov/work").join(&request.run_id);
    // Where the processes wrote, once the tests were measured: a run that
    // fails after that has evidence that cost the suite its wall clock.
    let recorded_in = std::cell::RefCell::new(None::<PathBuf>);
    let result = (|| {
        let recovered = recover_abandoned_runs(&root, &request.started_at).map_err(said)?;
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
        let files = discover_cpp_files(&root, source_roots.is_some())?;
        let paths = cpp_integrity_inputs(&files, &request.command).assertion_paths();
        let source_inputs = crate::source_capture::capture(&root, "cpp", paths)?;
        let integrity = integrity_of(&root, &files, &request.command, source_roots.as_deref())?;
        let copy = InCopy {
            root: &root,
            command: &request.command,
            run_id: &request.run_id,
            program: &request.program,
            lock: &lock,
            mutates: crate::go_run::mutants_requested(),
            keeps_outputs: true,
        };
        let source_inputs = source_inputs.manifest_beside_tests(&root);
        crate::lifecycle::sweep_replaced_beside_tests(&root);
        let adapter_ms = elapsed_ms(adapter_started);
        let ran = copy.run(files, diagnostics, &recorded_in)?;
        let publication_started = ran.ended;
        let (measured, recorded, exit_code) = (ran.measured, ran.recorded, ran.exit_code);
        let mut run = build_frontend_run(OwnedRunInputs {
            declaration: cpp_declaration(),
            manifest: &measured.manifest,
            probes: &measured.probes,
            evidence: &recorded.evidence,
            outcomes: &recorded.outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: cpp_coverage_model(),
        });
        name_kinds(&mut run.request.raw_results);
        // Before anything is written: a run that cannot be read back is not
        // a run.
        validate_frontend_report_request(&run.declaration, &run.request).map_err(said)?;
        let archive_path = work_directory.join("evidence.raw.gz");
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
        let mut entries = run.archive_entries();
        // As `supercov mutants` measures: the run's mutants, which its pass
        // plans from without measuring again.
        if copy.mutates {
            let set = crate::cpp_mutants::MUTANT_SET;
            let listed = MutantsFile::listed(crate::cpp_mutants::CPP, set, ran.mutants);
            entries.push(crate::evidence_archive::EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(&listed).expect("plain data serializes"),
            });
        }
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
                adapter_setup_ms: ran.timings.adapter_setup_ms + adapter_ms,
                evidence_publication_ms: elapsed_ms(publication_started),
                ..ran.timings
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
        let run_directory =
            publish_archived_run(&root, &metadata, &archive_path, archived).map_err(said)?;
        // fault-site: cpp-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(said)?;
        if copy.mutates {
            ran.state.forget_evidence(&root);
        }
        let tests = recorded.outcomes.iter().filter(|outcome| !outcome.setup);
        let result = DirectCppRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: tests.count(),
            source_files: measured.files,
            metadata,
        };
        // The process that made them ends here.
        std::mem::forget((measured, recorded, run));
        Ok(result)
    })();
    let result = result.map_err(|error: String| match recorded_in.take() {
        Some(evidence) => note_kept_evidence(&root, &evidence, &request.run_id, error),
        None => error,
    });
    if result.is_err() {
        let _ = remove_stored_tree_deferred(&root, &work_directory);
    }
    let release = lock.release().map_err(said);
    result.and_then(|result| release.map(|()| result))
}

/// What CMake wrote for ctest of each test in `build` and the directories that
/// names.
fn declared_in(build: &Path) -> BTreeMap<String, Declared> {
    let mut tests = BTreeMap::new();
    let mut left = vec![build.to_path_buf()];
    while let Some(directory) = left.pop() {
        // fault-site: cpp-run.declared-in
        let text = fs::read_to_string(directory.join("CTestTestfile.cmake")).unwrap_or_default();
        tests.extend(declared(&text));
        let below = text.lines().filter_map(|line| {
            let name = line.strip_prefix("subdirs(")?.strip_suffix(')')?;
            Some(directory.join(name.trim_matches('"')))
        });
        left.extend(below);
    }
    tests
}

/// Waits for the second to end in which something was last compiled. Some
/// builds tell what is newer by whole seconds, and would keep what they made
/// of a source before it changed.
fn wait_out(state: &State) {
    let second = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
    };
    // fault-site: cpp-run.wait-out
    let marks = fs::read_dir(state.marks()).into_iter().flatten().flatten();
    let written = marks.filter_map(|mark| mark.metadata().ok()?.modified().ok());
    let last = written.map(|time| second(time).as_secs()).max();
    let now = second(SystemTime::now());
    if last == Some(now.as_secs()) {
        let left = 1_000_000_000 - now.subsec_nanos();
        std::thread::sleep(std::time::Duration::from_nanos(left.into()));
    }
}

/// Why a command that ran left nothing to publish.
fn nothing_recorded(command: &str, exit_code: i32) -> String {
    if exit_code == 0 {
        return format!(
            "no program with Supercov's probes ran, though `{command}` passed: it built none of the source files Supercov measures, or ran programs that were built before. Configure a build with CMake, or have the command build what it tests; no run was published"
        );
    }
    format!(
        "`{command}` exited {exit_code} before any program with Supercov's probes ran; its own output above says why, and no run was published"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_names_the_project_names_the_copy() {
        let from = ["/tmp/p".to_owned(), "/private/tmp/p".to_owned()];
        let text = "a = /private/tmp/p\nb = /tmp/p/x:/tmp/p-2:/tmp/p.old /tmp/q";
        let expected = "a = /c\nb = /c/x:/tmp/p-2:/tmp/p.old /tmp/q";
        assert_eq!(named(text, &from, "/c"), expected);
        assert_eq!(named(text, &[String::new()], "/c"), text);
        let copy = "/tmp/p/.supercov/workspaces/workspace/p";
        assert_eq!(named(copy, &from, copy), copy);
        // As Windows and CMake write it, and as a string in a file does.
        let from = [r"C:\p".to_owned()];
        for copy in [
            r"C:\p\.supercov/workspaces\workspace\p",
            r"C:\p\.supercov\workspaces\workspace\p",
            r"C:\p\\.supercov\\workspaces\\workspace\\p",
        ] {
            assert_eq!(named(copy, &from, r"C:\c"), copy);
        }
        assert_eq!(named(r"C:\p\a", &from, r"C:\c"), r"C:\c\a");
    }
}
