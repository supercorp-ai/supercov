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
use std::time::{Duration, Instant, SystemTime};

use crate::cpp_build::{Says, builds, configured_in, environment, is_built, recording};
use crate::cpp_compiler::{Place, make_tools};
use crate::cpp_evidence::{
    CppRecorded, Declared, Naming, Program, changes, cpp_coverage_model, cpp_declaration, credit,
    declared, everything, listed, name_kinds, of_automake, read_processes,
};
use crate::cpp_manifest::{Measured, compiled, measure};
use crate::cpp_mutants::{BuiltMutants, of_the_build};
use crate::cpp_project::{
    CppFiles, DROPPED, Dropped, State, cpp_integrity_inputs, discover_cpp_files,
    prepare_cpp_project, read_and_plan,
};
use crate::cpp_strong::Again;
use crate::fault_fs as fs;
use crate::frontend_protocol::validate_frontend_report_request;
use crate::integrity::{
    ExplicitIntegrityInputs, FrontendIntegrityInputs, GitBeside, capture_run_inputs,
    create_explicit_run_integrity,
};
use crate::lifecycle::{
    ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
    recover_abandoned_runs, remove_scratch_tree_deferred, remove_stored_tree_deferred,
};
use crate::mutant_list::{CandidateMutant, MutantsFile};
use crate::orchestration::{
    ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan_with_supervisor,
};
use crate::owned_evidence::{OwnedRunInputs, build_frontend_run};
use crate::process_supervision::{CommandSpec, ProcessSupervisor, SupervisionOptions};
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
    let inputs = project_inputs(&files, command, source_roots);
    create_explicit_run_integrity(&root, &inputs, &FrontendIntegrityInputs::embedded_cpp())
        .map_err(said)
}

fn project_inputs(
    files: &CppFiles,
    command: &[String],
    source_roots: Option<&[String]>,
) -> ExplicitIntegrityInputs {
    let mut inputs = cpp_integrity_inputs(files, command);
    fold_roots_into_configuration(&mut inputs.execution_configuration, source_roots);
    inputs
}

/// What the project's code and tests are.
pub(crate) fn digests_of(
    root: &Path,
    files: &CppFiles,
) -> Result<BTreeMap<String, String>, String> {
    let names = files.sources.iter().chain(&files.tests).collect::<Vec<_>>();
    let read = crate::threads::parallel_map(&names, |file| {
        // fault-site: cpp-run.digests-of
        let text = fs::read(root.join(file)).map_err(|error| format!("{file}: {error}"));
        text.map(|text| ((*file).clone(), crate::cpp_project::digest(&text)))
    });
    read.into_iter().collect()
}

/// What lasts from one run of a copy to the next, beside it.
pub(crate) fn state_of(root: &Path, workspace: &Path) -> State {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let beside = workspace.parent().unwrap_or(workspace);
    State(beside.join(format!(".{name}.cpp")))
}

/// Files and links to files in the tree. A build directory that is moved
/// or discarded as a whole needs no inspection of its individual files.
fn files_below(root: &Path, skipped: &BTreeSet<&Path>) -> Vec<PathBuf> {
    fn walk(root: &Path, at: &Path, skipped: &BTreeSet<&Path>, found: &mut Vec<PathBuf>) {
        // fault-site: cpp-run.files-below
        for entry in fs::read_dir(at).into_iter().flatten().flatten() {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .expect("a directory entry is below its root");
            if skipped.contains(relative) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            match entry.file_type() {
                Ok(kind)
                    if kind.is_dir()
                        && !matches!(name.as_ref(), ".git" | ".supercov" | "node_modules") =>
                {
                    walk(root, &path, skipped, found);
                }
                // Libtool links to the libraries it makes. An environment of
                // Python's, for one, links to what is of the system.
                Ok(kind) if kind.is_file() || kind.is_symlink() && links_within(root, &path) => {
                    found.push(relative.to_owned());
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, skipped, &mut found);
    found
}

fn links_within(root: &Path, link: &Path) -> bool {
    let target = crate::workspace::canonicalize_simplified(link);
    let root = crate::workspace::canonicalize_simplified(root);
    target.is_ok_and(|target| target.is_file() && root.is_ok_and(|root| target.starts_with(root)))
}

/// The files of the project that it was built into: in the copy they would
/// look up to date, and have no probes in them. One that somebody committed
/// is a part of the project.
fn built_files(
    root: &Path,
    committed: &BTreeSet<String>,
    shared: &BTreeSet<&Path>,
) -> BTreeSet<String> {
    let files = files_below(root, shared);
    let built = crate::threads::parallel_map(&files, |file| {
        let name = file.to_string_lossy().replace('\\', "/");
        (!committed.contains(&name) && is_built(&root.join(file))).then_some(name)
    });
    built.into_iter().flatten().collect()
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
/// into its makefiles, and `make check` would test the programs there. What is
/// `carried` over was built in a copy, and names that.
fn name_the_copy(root: &Path, workspace: &Path, committed: &BTreeSet<String>, carried: &[PathBuf]) {
    let from = root.to_string_lossy();
    let shell = std::env::var("PWD").unwrap_or_default();
    // As the shell calls it, where that is by a link.
    let same = crate::workspace::canonicalize_simplified(Path::new(&shell));
    let from = [shell.as_str(), &from].map(|name| name.trim_end_matches('/').to_owned());
    let from = &from[usize::from(same.is_ok_and(|same| same != root))..];
    let to = workspace.to_string_lossy();
    let names = from.iter().filter(|name| !name.is_empty());
    let names = names.flat_map(|name| spellings(name, &to));
    let names = names.collect::<Vec<_>>();
    let moved = carried.iter().map(PathBuf::as_path).collect();
    let mut files = files_below(workspace, &moved);
    files.retain(|file| !committed.contains(&*file.to_string_lossy().replace('\\', "/")));
    crate::threads::parallel_map(&files, |file| {
        let path = workspace.join(file);
        // fault-site: cpp-run.name-the-copy
        let bytes = fs::read(&path).unwrap_or_default();
        let is_in = |name: &str| memchr::memmem::find(&bytes, name.as_bytes()).is_some();
        if !names.iter().any(|(name, _)| is_in(name)) {
            return;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return;
        };
        let named = named(&text, &names);
        if named != text && !named.contains('\0') {
            // A build is not to take it for one that was edited.
            let time = fs::metadata(&path).and_then(|metadata| metadata.modified());
            let written = fs::write(&path, named).and(time);
            let _ = written.and_then(|time| crate::workspace::give_time(&path, time));
        }
    });
}

/// How what builds a project may write the directory `from`, each with how it
/// writes `to`: on Windows make has `C:/a`, and a string in a file `C:\\a`.
fn spellings(from: &str, to: &str) -> Vec<(String, String)> {
    let mut all = vec![(from.to_owned(), to.to_owned())];
    if from.contains('\\') {
        all.extend(["/", r"\\"].map(|between| {
            let to = to.replace('/', r"\");
            (from.replace('\\', between), to.replace('\\', between))
        }));
    }
    all
}

/// `text` with the second of each of `names` for the first, but where that is
/// only how the name of another begins, or names the copy already.
fn named(text: &str, names: &[(String, String)]) -> String {
    let mut named = String::new();
    let mut rest = text;
    let next = |rest: &str| {
        let found = names.iter();
        let found = found.filter_map(|(name, to)| Some((rest.find(name)?, name.len(), to)));
        found.min_by_key(|(at, length, _)| (*at, usize::MAX - length))
    };
    while let Some((at, length, to)) = next(rest) {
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
    let files = files_below(workspace, &BTreeSet::new());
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

/// What of the last copy, which has the files `made`, a build goes on from:
/// the directories CMake built in and, where the build is beside the sources, each file it made. `built` are
/// those of the project's own such build.
fn carried(
    root: &Path,
    previous: &Path,
    made: Vec<PathBuf>,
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
    let made = made.into_iter().filter(|file| {
        (built.contains(&file.to_string_lossy().replace('\\', "/"))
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
        before_build: impl FnOnce(),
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
        // A build directory in the project is left out of the copy. If the
        // old copy also built there, it supplies the whole directory or none
        // of it. Neither tree needs the list of built files inside it.
        let configured = configured_in(&previous);
        let old = configured.iter().map(Path::new).collect::<BTreeSet<_>>();
        let shared = files
            .builds
            .iter()
            .map(Path::new)
            .filter(|path| old.contains(path))
            .collect();
        let ((committed, mut left), made) = crate::threads::both(
            || {
                let committed = committed(root);
                let built = built_files(root, &committed, &shared);
                (committed, built)
            },
            || files_below(&previous, &old),
        );
        // An older copy can have a switched object and an executable that
        // still has no switches. Rebuild that copy once, even on a repeat.
        let mut reused = if has_link_time(&state) {
            carried(root, &previous, made, &configured, current, &left)
        } else {
            Vec::new()
        };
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
        // Neither the compilers there are nor what is in the sources waits for
        // the copy, only for where Supercov keeps things.
        crate::workspace::ensure_container(root).map_err(said)?;
        let paths = std::env::var_os("PATH").unwrap_or_default();
        let plan = || read_and_plan(root, &files.sources, self.mutates, Some(&state)).ok();
        let ((made, ahead), copied) = crate::threads::both(
            || crate::threads::both(|| make_tools(&state, self.program, &paths), plan),
            || replace_workspace_with_times(root, lock, &reused, &left, asked).map_err(said),
        );
        let (workspace, replaced) = copied?;
        for (link, to) in links {
            // fault-site: cpp-run.links
            let _ = create_link(&to, &workspace.join(link), false);
        }
        let workspace_preparation_ms = elapsed_ms(workspace_started);

        let roots =
            ExplicitSourceRoots::from_environment_in(root, &workspace, &ambient).map_err(said)?;
        let evidence = state.evidence();
        // fault-site: cpp-run.forget-evidence
        remove_scratch_tree_deferred(root, &evidence).map_err(said)?;
        // fault-site: cpp-run.evidence
        fs::create_dir_all(&evidence).map_err(said)?;
        let roots = roots.as_ref();
        let mut project =
            prepare_cpp_project(&workspace, &state, files, roots, self.mutates, ahead)?;
        name_the_copy(root, &workspace, &committed, &reused);
        if let Some(replaced) = replaced {
            if state.json::<BTreeMap<_, _>>("digests.json") != project.digests {
                wait_out(&state);
            }
            keep_times(&replaced, &workspace);
            // fault-site: cpp-run.forget-replaced
            remove_scratch_tree_deferred(root, &replaced).map_err(said)?;
        }
        hide_rewritten_files(&workspace, &project.rewritten);
        let place = Place {
            root: root.to_owned(),
            workspace: workspace.clone(),
            builds: needed.iter().map(|build| build.directory.clone()).collect(),
            mutates: self.mutates,
        };
        if state.json::<Place>("place.json").mutates != self.mutates {
            forget_compiled_headers(&workspace);
        }
        made.and_then(|()| state.keep_json("digests.json", &project.digests))
            .and_then(|()| state.keep_json("place.json", &place))?;
        before_build();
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
        let steps = needed.iter();
        let steps = steps.map(|build| build.steps(&state, root, &workspace, &says));
        let steps = steps.collect::<Result<Vec<_>, _>>()?;
        for step in steps.into_iter().flatten() {
            let log = state
                .0
                .join(format!("{}-{}.log", step.name, preparation.len()));
            let _ = fs::remove_file(&log);
            let mut spec = command(step.program.into(), step.arguments, Some(log));
            let known = spec.environment.get_or_insert_default();
            *known = with_settings(std::mem::take(known), step.settings);
            preparation.push(ExecutionPhase {
                name: step.name,
                kind: PhaseKind::Build,
                command: spec,
            });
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
        // A rebuild for mutation testing keeps its outputs in the copy.
        let before = self
            .keeps_outputs
            .then(|| workspace_output_baseline(&workspace))
            .transpose()
            .map_err(said)?;
        // The old workspace has now moved to the trash. Empty it during
        // the build and tests, including when a mutation run builds a copy.
        crate::lifecycle::sweep_replaced_beside_tests(root);
        let started = SystemTime::now();
        let supervisor = ProcessSupervisor::new().map_err(said)?.recording_pipes();
        let execution =
            execute_plan_with_supervisor(&supervisor, &plan, options, diagnostics, |_, _| Ok(()))
                .map_err(said)?;
        let pipes = supervisor.into_pipes();
        let phases = execution.phases.iter();
        let prepared = phases.filter(|phase| phase.kind != PhaseKind::Test);
        let instrumented_build_ms = prepared.map(|phase| phase.duration_ms as f64).sum::<f64>();
        let tested = execution
            .phases
            .iter()
            .find(|phase| phase.kind == PhaseKind::Test);
        let test_command_ms = tested.map_or(0.0, |phase| phase.duration_ms as f64);
        let sync = || {
            before.as_ref().map(|baseline| {
                let rewritten = project.rewritten.iter().map(PathBuf::from).collect();
                sync_outputs_of(CommandOutputs::Cpp, root, &workspace, baseline, &rewritten)
            })
        };
        // What the processes wrote is beside the copy, not in it.
        let (outputs, processes) = crate::threads::both(sync, || read_processes(&evidence, &pipes));
        if let Some(outputs) = outputs {
            for line in describe_command_outputs(&outputs.map_err(said)?) {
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
                "the project does not build in Supercov's copy of it (exit code {exit_code}); its own output above says why, and no run was published"
            ));
        }

        let publication_started = Instant::now();
        let processes = processes?;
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
                ran.iter_mut().for_each(|test| {
                    test.told = told.get(&test.name).cloned().unwrap_or_default();
                    test.build.clone_from(&build);
                });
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
        let measured = measure(&mut project, &compiled, &dropped, &ran, roots)?;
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
        remember_link(&state, &recorded.programs)?;
        if self.mutates {
            // Nothing asks a run's record how to run its programs again.
            let mut programs = std::mem::take(&mut recorded.programs);
            // One that was not seen itself has no environment.
            let seen = programs.iter_mut();
            seen.filter(|program| !program.environment.is_empty())
                .for_each(|program| {
                    program.environment = changes(&program.environment, &environment);
                });
            digests_of(root, &project.files).and_then(|digests| {
                let again = Again {
                    command: self.command.to_vec(),
                    digests,
                    numbers: listed.numbers,
                    programs,
                };
                again.keep(&state)
            })?;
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
        // Git can read the checkout while the copy is prepared. Finish
        // before any command of the project can change what git sees.
        let git = GitBeside::of(&root);
        let files = discover_cpp_files(&root, source_roots.is_some())?;
        let inputs = project_inputs(&files, &request.command, source_roots.as_deref());
        let (source_inputs, mut integrity) =
            capture_run_inputs(&root, &inputs, &FrontendIntegrityInputs::embedded_cpp())?;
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
        let adapter_ms = elapsed_ms(adapter_started);
        let ran = copy.run(files, diagnostics, &recorded_in, || {
            integrity.git = git.said();
        })?;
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

/// `known` with those of `settings` that it does not say already.
fn with_settings(
    mut known: Vec<(OsString, OsString)>,
    settings: Vec<(OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    let names = known.iter().map(|(name, _)| name.clone());
    let names = names.collect::<BTreeSet<_>>();
    let new = settings.into_iter();
    known.extend(new.filter(|(name, _)| !names.contains(name)));
    known
}

/// What CMake wrote for ctest of each test in `build` and the directories that
/// names.
fn declared_in(build: &Path) -> BTreeMap<String, Declared> {
    let mut tests = BTreeMap::new();
    let mut left = Vec::new();
    let mut directory = build.to_path_buf();
    loop {
        // fault-site: cpp-run.declared-in
        let text = fs::read_to_string(directory.join("CTestTestfile.cmake")).unwrap_or_default();
        tests.extend(declared(&text));
        let below = text.lines().filter_map(|line| {
            let name = line.strip_prefix("subdirs(");
            let name = name.and_then(|name| name.strip_suffix(')'));
            name.map(|name| directory.join(name.trim_matches('"')))
        });
        left.extend(below.collect::<Vec<_>>());
        let Some(next) = left.pop() else {
            break;
        };
        directory = next;
    }
    tests
}

const LAST_LINK: &str = "last-link.json";

pub(crate) fn has_link_time(state: &State) -> bool {
    state.json::<Option<u64>>(LAST_LINK).is_some()
}

/// The link can finish after the last compiler mark or run again after an
/// edit to the tests alone. A run that reuses a program must not advance
/// its time. Keep just the second, never the command line.
fn remember_link(state: &State, programs: &[Program]) -> Result<(), String> {
    let paths = programs
        .iter()
        .filter_map(|program| {
            let name = program.arguments.first()?;
            Some(program.directory.join(name))
        })
        .collect::<BTreeSet<_>>();
    let linked = paths
        .iter()
        .filter_map(|path| {
            let time = fs::metadata(path).and_then(|entry| entry.modified()).ok()?;
            Some(since_epoch(time).as_secs())
        })
        .max()
        // Some launchers do not name a file. The link still happened
        // before the test command returned.
        .unwrap_or_else(|| since_epoch(SystemTime::now()).as_secs());
    state.keep_json(LAST_LINK, &linked)
}

fn since_epoch(time: SystemTime) -> Duration {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Some builds compare times in whole seconds. A new object and the old
/// executable can then look equally old, and make skips the link.
fn wait_out(state: &State) {
    let last = last_build(state);
    if let Some(left) = wait_for_link(last, since_epoch(SystemTime::now())) {
        std::thread::sleep(left);
    }
}

fn last_build(state: &State) -> Option<u64> {
    // Include compiler marks from older workspaces and interrupted builds.
    // fault-site: cpp-run.wait-out
    let marks = fs::read_dir(state.marks()).into_iter().flatten().flatten();
    let written = marks.filter_map(|mark| {
        let metadata = mark.metadata();
        metadata.and_then(|metadata| metadata.modified()).ok()
    });
    let compiled = written.map(|time| since_epoch(time).as_secs()).max();
    compiled.max(state.json::<Option<u64>>(LAST_LINK))
}

fn wait_for_link(last: Option<u64>, now: Duration) -> Option<Duration> {
    (last == Some(now.as_secs()))
        .then(|| Duration::from_secs(1) - Duration::from_nanos(now.subsec_nanos().into()))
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
    fn a_link_can_finish_in_the_next_second() {
        let root = directory("relink", &["marks/compile", "program"]);
        let state = State(root.clone());
        let compiled = last_build(&state).unwrap();
        let linked = compiled + 1;
        let after = Duration::from_secs(linked) + Duration::from_millis(250);
        assert_eq!(wait_for_link(last_build(&state), after), None);
        let program = Program {
            arguments: vec!["program".into(), "test".into()],
            directory: root.clone(),
            ..Program::default()
        };
        let executable = std::fs::File::create(root.join("program")).unwrap();
        executable
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(linked))
            .unwrap();
        drop(executable);
        let programs = [program.clone(), Program::default(), program];
        remember_link(&state, &programs).unwrap();
        assert_eq!(
            wait_for_link(last_build(&state), after),
            Some(Duration::from_millis(750))
        );
        assert_eq!(
            wait_for_link(last_build(&state), Duration::from_secs(linked + 1)),
            None
        );
        // A launcher that names no file leaves an upper bound on the link.
        std::fs::remove_file(root.join("program")).unwrap();
        let before = since_epoch(SystemTime::now()).as_secs();
        remember_link(&state, &programs).unwrap();
        assert!(last_build(&state).unwrap() >= before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_names_the_project_names_the_copy() {
        let names = ["/tmp/p", "/private/tmp/p"].map(|from| (from.to_owned(), "/c".to_owned()));
        let text = "a = /private/tmp/p\nb = /tmp/p/x:/tmp/p-2:/tmp/p.old /tmp/q /tmp/pq";
        let expected = "a = /c\nb = /c/x:/tmp/p-2:/tmp/p.old /tmp/q /tmp/pq";
        assert_eq!(named(text, &names), expected);
        assert_eq!(named(text, &[]), text);
        let copy = "/tmp/p/.supercov/workspaces/workspace/p";
        assert_eq!(named(copy, &names), copy);
        assert_eq!(spellings("/tmp/p", copy).len(), 1);
        // As Windows, make and a string in a file write it.
        let names = spellings(r"C:\p", r"C:\p\.supercov/workspaces\c");
        for (text, expected) in [
            (r"C:\p\a", r"C:\p\.supercov/workspaces\c\a"),
            ("C:/p/a", "C:/p/.supercov/workspaces/c/a"),
            (r"C:\\p\\a", r"C:\\p\\.supercov\\workspaces\\c\\a"),
            (r"C:\pq C:/p-2", r"C:\pq C:/p-2"),
        ] {
            assert_eq!(named(text, &names), expected);
            assert_eq!(named(expected, &names), expected);
        }
    }

    #[test]
    fn a_build_is_told_only_what_it_was_not_told_already() {
        let of = |pairs: &[(&str, &str)]| {
            let pairs = pairs
                .iter()
                .map(|(name, value)| (name.into(), value.into()));
            pairs.collect::<Vec<(OsString, OsString)>>()
        };
        let told = with_settings(of(&[("CC", "a")]), of(&[("CC", "b"), ("CXX", "c")]));
        assert_eq!(told, of(&[("CC", "a"), ("CXX", "c")]));
    }

    #[test]
    fn a_run_without_a_command_or_a_project_is_refused() {
        let run = |root: &Path, command: &[&str]| {
            let request = DirectCppRunRequest {
                root: root.to_owned(),
                command: command.iter().map(|word| (*word).to_owned()).collect(),
                run_id: "run-1".into(),
                started_at: "unix-ms-1".into(),
                program: PathBuf::new(),
            };
            run_direct_cpp(&request, &mut Vec::new()).unwrap_err()
        };
        let here = std::env::temp_dir();
        assert_eq!(run(&here, &[]), "test command must not be empty");
        // Its copy would have no name.
        let top = here.ancestors().last().unwrap();
        assert!(!run(top, &["make"]).is_empty());
    }

    /// A directory of a test's own.
    fn directory(name: &str, files: &[&str]) -> PathBuf {
        let name = format!("supercov-cpp-run-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        canonicalize_simplified(&root).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_s_files_are_those_and_links_to_them() {
        let root = directory("below", &["in/a.o", "in/b/c", ".git/d", "out/e"]);
        let at = root.join("in");
        for (to, link) in [
            ("a.o", "own"),
            ("b", "directory"),
            ("../out/e", "outside"),
            ("none", "nothing"),
        ] {
            std::os::unix::fs::symlink(to, at.join(link)).unwrap();
        }
        let _socket = std::os::unix::net::UnixListener::bind(at.join("s"));
        let mut found = files_below(&at, &BTreeSet::new());
        found.sort();
        assert_eq!(found, ["a.o", "b/c", "own"].map(PathBuf::from));
        assert!(!links_within(Path::new("/none/at/all"), &at.join("own")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_whole_build_is_left_out_of_the_file_list() {
        let root = directory(
            "whole",
            &[
                "a/obj/files/q.o",
                "a/obj2/r.o",
                "obj/s.o",
                "x.o",
                ".git/config",
                ".supercov/results",
                "a/node_modules/lib.o",
            ],
        );
        let skipped = [Path::new("a/obj"), Path::new("x.o"), Path::new("")].into();
        let mut found = files_below(&root, &skipped);
        found.sort();
        assert_eq!(found, ["a/obj2/r.o", "obj/s.o"].map(PathBuf::from));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn headers_kept_compiled_are_forgotten() {
        let root = directory("kept", &["a.pch", "b/c.gch", "d.o", "e"]);
        forget_compiled_headers(&root);
        let mut left = files_below(&root, &BTreeSet::new());
        left.sort();
        assert_eq!(left, ["d.o", "e"].map(PathBuf::from));
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        forget_compiled_headers(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_a_build_wrote_names_the_copy_and_what_is_no_text_does_not() {
        let root = directory(
            "names",
            &["copy/a", "copy/b", "copy/c", "copy/d", "copy/e", "copy/f/a"],
        );
        let copy = root.join("copy");
        let name = root.to_string_lossy().into_owned();
        let write = |file: &str, text: &[u8]| std::fs::write(copy.join(file), text).unwrap();
        write("a", format!("at = {name}\n").as_bytes());
        write("b", format!("at = {name}\n\0").as_bytes());
        write("c", format!("at = {name}-2\n").as_bytes());
        write("d", &[name.as_bytes(), b"\xff"].concat());
        write("e", b"none");
        write("f/a", format!("at = {name}\n").as_bytes());
        let time = std::fs::metadata(copy.join("a"))
            .unwrap()
            .modified()
            .unwrap();
        name_the_copy(&root, &copy, &committed(&root), &["f".into()]);
        let read = |file: &str| std::fs::read(copy.join(file)).unwrap();
        let named = format!("at = {}\n", copy.display());
        assert_eq!(read("a"), named.as_bytes());
        assert_eq!(
            std::fs::metadata(copy.join("a"))
                .unwrap()
                .modified()
                .unwrap(),
            time
        );
        assert_eq!(read("b"), format!("at = {name}\n\0").as_bytes());
        assert_eq!(read("c"), format!("at = {name}-2\n").as_bytes());
        // What was built in a copy is as it was.
        assert_eq!(read("f/a"), format!("at = {name}\n").as_bytes());
        assert!(read("d").ends_with(b"\xff") && read("e") == b"none");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_build_goes_on_from_what_is_its_own() {
        let root = directory(
            "carried",
            &["old/out/a.o", "old/a.o", "old/b.o", "b.o", "old/removed.c"],
        );
        let program = std::env::current_exe().unwrap();
        for file in ["old/out/a.o", "old/a.o", "old/b.o"] {
            std::fs::copy(&program, root.join(file)).unwrap();
        }
        let builds = [String::new(), "out".to_owned()];
        let skipped = builds.iter().map(Path::new).collect();
        let of = |current, built: &[&str]| {
            let built = built.iter().map(|file| (*file).to_owned()).collect();
            let mut carried = carried(
                &root,
                &root.join("old"),
                files_below(&root.join("old"), &skipped),
                &builds,
                current,
                &built,
            );
            carried.sort();
            carried
        };
        assert_eq!(of(true, &[]), ["a.o", "out"].map(PathBuf::from));
        assert_eq!(of(false, &["b.o"]), ["a.o", "b.o"].map(PathBuf::from));
        let none = carried(
            &root,
            &root.join("none"),
            files_below(&root.join("none"), &skipped),
            &builds,
            true,
            &BTreeSet::new(),
        );
        assert!(none.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tests_are_declared_in_each_directory_cmake_names() {
        let root = directory(
            "declared",
            &["CTestTestfile.cmake", "a b/CTestTestfile.cmake"],
        );
        let declares =
            |name: &str| format!("set_tests_properties({name} PROPERTIES  LABELS \"a\")\n");
        let first = declares("one") + "subdirs(\"a b\")\nsubdirs(none)\nsubdirs(\n";
        std::fs::write(root.join("CTestTestfile.cmake"), first).unwrap();
        std::fs::write(root.join("a b/CTestTestfile.cmake"), declares("two")).unwrap();
        let tests = declared_in(&root).into_keys().collect::<Vec<_>>();
        assert_eq!(tests, ["one", "two"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
