//! Public, isolated Rust coverage run lifecycle.

use crate::fault_fs as fs;
use std::{
    collections::{BTreeSet, HashSet},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::{
    integrity::{
        ExplicitIntegrityInputs, FrontendIntegrityInputs, GitBeside, capture_run_inputs,
        create_explicit_run_integrity,
    },
    lifecycle::{
        ProjectLock, finalize_published_run, recover_abandoned_runs, remove_stored_tree_deferred,
    },
    run_store::{InstrumentedBuildCache, RawEvidenceMetadata, RunMetadata, RunTimings},
    rust_build_cache::{
        RustBuildKeys, check_rust_build, claim_target, open_target, owns_target,
        read_rust_build_cache, rust_build_keys, rust_target_directory, write_rust_build_cache,
    },
    rust_project::{PreparedRustProject, prepare_with_compiler},
    rust_test_runner::run_project_tests,
    workspace::{cached_workspace_path, recover_cached_workspace, replace_cached_workspace},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectRustRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectRustRunResult {
    pub run_id: String,
    pub run_directory: PathBuf,
    pub exit_code: i32,
    pub tests: usize,
    pub artifacts: usize,
    pub recovered_runs: Vec<String>,
    pub metadata: RunMetadata,
}

/// What `supercov -- cargo test … --no-run` did: built the instrumented
/// copy, or found it built, and recorded no run.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedRustBuild {
    /// The project's copies and its target directory, relative to the
    /// project: what a run elsewhere needs, at the same path, to reuse the
    /// build.
    pub carry: Vec<PathBuf>,
    /// The build was there already: nothing was built.
    pub reused: bool,
    pub artifacts: usize,
    pub workspace_preparation_ms: f64,
    pub build_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RustRunOutcome {
    Run(Box<DirectRustRunResult>),
    Prepared(PreparedRustBuild),
}

/// The command a run gives, when `command` is that command with `--no-run`
/// among Cargo's arguments: what follows `--` is libtest's and stays.
fn without_no_run(command: &[String]) -> Option<Vec<String>> {
    let libtest = command
        .iter()
        .position(|argument| argument == "--")
        .unwrap_or(command.len());
    let (cargo, rest) = command.split_at(libtest);
    if !cargo.iter().any(|argument| argument == "--no-run") {
        return None;
    }
    Some(
        cargo
            .iter()
            .filter(|argument| *argument != "--no-run")
            .chain(rest)
            .cloned()
            .collect(),
    )
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

const ROOT_INPUT_EXCLUSIONS: &[&str] = &[
    ".cache",
    ".git",
    ".supercov",
    ".mcdc-pool",
    "node_modules",
    "target",
    "build",
    "dist",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    "playwright-report",
    "test-results",
];

/// An LLVM profile, written to the working directory by default: what a
/// binary built for coverage leaves, never what a build reads. Counted as
/// configuration, writing one -- to import its lines -- made every run stale.
fn is_coverage_output(name: &str) -> bool {
    let extension = Path::new(name).extension().and_then(|value| value.to_str());
    matches!(extension, Some("profraw" | "profdata"))
}

/// Every path the walk visits was joined onto the root it started from.
const UNDER_ROOT: &str = "a walked path lies under the root";

#[derive(Default)]
struct ProjectInputs {
    files: Vec<PathBuf>,
    links: Vec<String>,
    excluded: HashSet<PathBuf>,
}

fn collect_project_inputs(
    root: &Path,
    directory: &Path,
    root_level: bool,
    inputs: &mut ProjectInputs,
) -> Result<(), String> {
    let entries =
        // fault-site: rust-run.collect-project-inputs
        fs::read_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut named = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        // Check for wasm-bindgen output while listing the directory. A
        // matching file at the project root never excludes the project.
        if !root_level && name.to_str().is_some_and(|name| name.ends_with("_bg.wasm")) {
            inputs.excluded.insert(directory.to_owned());
            return Ok(());
        }
        named.push((name, entry));
    }
    named.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    for (name, entry) in named {
        let path = entry.path();
        let name = name
            .into_string()
            .map_err(|_| format!("Rust project contains a non-UTF-8 path: {}", path.display()))?;
        if (root_level && ROOT_INPUT_EXCLUSIONS.contains(&name.as_str()))
            // wrangler's local state (`.wrangler/`), which `wrangler dev`
            // writes beside a Worker: what it served, never what Cargo reads.
            || matches!(name.as_str(), ".supercov" | ".mcdc-pool" | ".wrangler")
            || is_coverage_output(&name)
        {
            inputs.excluded.insert(path);
            continue;
        }
        let file_type = fs::file_type(&entry).map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            // A crate in a subdirectory can have its own target directory.
            if cargo_output_directory(&path) {
                inputs.excluded.insert(path);
                continue;
            }
            collect_project_inputs(root, &path, false, inputs)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(root).expect(UNDER_ROOT);
            inputs.files.push(relative.to_owned());
        } else if file_type.is_symlink() {
            let relative = path.strip_prefix(root).expect(UNDER_ROOT);
            let target = fs::read_link(&path).map_err(|error| error.to_string())?;
            inputs.links.push(format!(
                "{}=>{}",
                relative.to_string_lossy().replace('\\', "/"),
                target.to_string_lossy().replace('\\', "/")
            ));
        } else {
            return Err(format!(
                "unsupported Rust project input: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// A Cargo target directory, told by what Cargo keeps in it.
fn cargo_output_directory(path: &Path) -> bool {
    path.join(".rustc_info.json").is_file()
        || path.join(".cargo-lock").is_file()
        || fs::read(path.join("CACHEDIR.TAG"))
            .is_ok_and(|tag| tag.windows(5).any(|window| window == b"cargo"))
}

/// The files the project's `.gitignore` files leave in, relative to `root`;
/// None outside a git repository, where nothing is ignored.
fn kept_by_gitignore(root: &Path, excluded: HashSet<PathBuf>) -> Option<HashSet<PathBuf>> {
    if !root
        .ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
    {
        return None;
    }
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .git_ignore(true)
        .parents(!crate::source_discovery::ignored_by_enclosing_repository(
            root,
        ))
        .require_git(true)
        .follow_links(false)
        // Only files from the first walk can become inputs. In particular,
        // don't walk .git/objects or a Cargo output tree to filter them.
        .filter_entry(move |entry| !excluded.contains(entry.path()))
        .build();
    Some(
        walker
            .filter_map(Result::ok)
            .filter_map(|entry| entry.path().strip_prefix(root).ok().map(Path::to_owned))
            .collect(),
    )
}

pub(crate) fn collect_integrity_inputs(
    root: &Path,
    command: &[String],
) -> Result<ExplicitIntegrityInputs, String> {
    let mut inputs = ProjectInputs::default();
    collect_project_inputs(root, root, true, &mut inputs)?;
    let ProjectInputs {
        mut files,
        mut links,
        excluded,
    } = inputs;
    // What the project's own `.gitignore` excludes is no input a checkout
    // carries: a `.zig-cache/` cargo-zigbuild leaves, a local `.env`. Counted
    // as configuration, it made a run copied to CI read as stale. Only the
    // project's `.gitignore` files decide, inside a git repository, as for
    // source discovery: global excludes differ between machines.
    let tracked = kept_by_gitignore(root, excluded);
    files.retain(|file| tracked.as_ref().is_none_or(|kept| kept.contains(file)));
    files.sort();
    files.dedup();
    links.sort();
    links.dedup();
    let mut source_files = Vec::new();
    let mut dependency_files = Vec::new();
    let mut configuration_files = Vec::new();
    for file in files {
        if file.extension().and_then(|value| value.to_str()) == Some("rs") {
            source_files.push(file);
        } else if matches!(
            file.file_name().and_then(|value| value.to_str()),
            Some("Cargo.toml" | "Cargo.lock")
        ) {
            dependency_files.push(file);
        } else {
            configuration_files.push(file);
        }
    }
    // Inline `#[cfg(test)]` modules make every Rust source file a possible test
    // input. Hashing the same file in both domains is intentional and prevents
    // stale reuse when only an inline test changes.
    let test_files = source_files.clone();
    let mut execution_configuration = command.join("\0").into_bytes();
    for link in links {
        execution_configuration.push(0);
        execution_configuration.extend_from_slice(link.as_bytes());
    }
    Ok(ExplicitIntegrityInputs {
        source_files,
        test_files,
        dependency_files,
        configuration_files,
        execution_configuration,
    })
}

/// In a copy of a project that had no lockfile.
const NO_LOCKFILE: &str = ".supercov/no-lockfile";

/// The lockfile Cargo wrote in the last copy goes on into this one, as it
/// stays in a project Cargo runs in. Without it Cargo asked the registry for
/// every dependency again after each edit, 200 ms of a run, and could answer
/// with other versions than the run before. Only one Cargo wrote for a project
/// that had none: a lockfile the project had and no longer has was deleted to
/// be resolved again.
fn keep_lockfile(root: &Path, replaced: &Path, workspace: &Path) {
    if replaced.join(NO_LOCKFILE).exists() && !root.join("Cargo.lock").exists() {
        let _ = fs::rename(replaced.join("Cargo.lock"), workspace.join("Cargo.lock"));
    }
}

pub fn current_rust_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<crate::run_store::RunIntegrity, String> {
    // fault-site: rust-run.current-rust-integrity
    let root = fs::canonicalize(root).map_err(|error| error.to_string())?;
    let mut inputs = collect_integrity_inputs(&root, command)?;
    crate::source_discovery::fold_roots_into_configuration(
        &mut inputs.execution_configuration,
        source_roots,
    );
    create_explicit_run_integrity(&root, &inputs, &FrontendIntegrityInputs::embedded_rust())
        .map_err(|error| error.to_string())
}

pub fn run_direct_rust(
    request: &DirectRustRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<RustRunOutcome, String> {
    run_direct_rust_timed(
        request,
        diagnostics,
        std::env::var("SUPERCOV_PHASE_TIMING").as_deref() == Ok("1"),
    )
}

/// `run_direct_rust`, saying where preparing the workspace went when
/// `phase_timing` (`SUPERCOV_PHASE_TIMING=1`).
fn run_direct_rust_timed(
    request: &DirectRustRunRequest,
    diagnostics: &mut dyn Write,
    phase_timing: bool,
) -> Result<RustRunOutcome, String> {
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    // Read before anything is started, as every language's run reads them:
    // a value that is no number of milliseconds is refused here.
    let supervision = crate::process_supervision::SupervisionOptions::from_environment()
        .map_err(|error| error.to_string())?;
    let timeout = crate::process_supervision::positive_milliseconds(
        std::env::var("SUPERCOV_TEST_TIMEOUT_MS").ok().as_deref(),
        "SUPERCOV_TEST_TIMEOUT_MS",
    )
    .map_err(|error| error.to_string())?;
    // The shared probe runtime maps its evidence file and hooks thread and
    // process creation on macOS, Linux and Windows; on any other host every
    // probe is a no-op, so a run there would report zero coverage without a
    // word of explanation. Refuse plainly instead.
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    return Err(
        "Rust suites are not supported on this platform: the probe transport has no implementation here, so a run would measure nothing"
            .into(),
    );
    let total_started = Instant::now();
    let initialization_started = Instant::now();
    let root = fs::canonicalize(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    // `--no-run` builds what a run of the same command without it builds,
    // under the same key, and runs nothing.
    let build_only = without_no_run(&request.command);
    let request = &DirectRustRunRequest {
        command: build_only
            .clone()
            .unwrap_or_else(|| request.command.clone()),
        ..request.clone()
    };
    let initialization_ms = elapsed_ms(initialization_started);
    let git = GitBeside::of(&root);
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

        // `wasm-pack test` is learned once and then run as the `cargo test` it
        // stands for; the run keeps the command it was given.
        let learned = if crate::rust_wasm_pack::is_wasm_pack_test(&request.command) {
            Some(crate::rust_wasm_pack::learn(
                &root,
                &request.command,
                &root.join(".supercov/work").join(&request.run_id),
            )?)
        } else {
            None
        };
        let command: &[String] = learned
            .as_ref()
            .map_or(&request.command, |learned| &learned.command);
        let runner_environment = learned
            .as_ref()
            .map(|learned| learned.runner_environment.clone())
            .unwrap_or_default();
        let adapter_started = Instant::now();
        let source_roots = crate::source_discovery::configured_source_roots(
            &std::env::vars().collect::<std::collections::BTreeMap<_, _>>(),
        );
        let target_directory = rust_target_directory(&root);
        let mut cache_read_ms = 0.0;
        // The compiler and Cargo take longest to say what they are: what the
        // run is made from, and the build kept from the last one, are read
        // meanwhile.
        let versions = || crate::rust_build_cache::tool_versions(&root, command);
        let (tools, read) = crate::threads::both(versions, || {
            let mut inputs = collect_integrity_inputs(&root, &request.command)?;
            crate::source_discovery::fold_roots_into_configuration(
                &mut inputs.execution_configuration,
                source_roots.as_deref(),
            );
            let (sources, integrity) =
                capture_run_inputs(&root, &inputs, &FrontendIntegrityInputs::embedded_rust())?;
            recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
            let workspace = cached_workspace_path(&root, &lock);
            if let Some(planted) = crate::workspace::planted_cargo_configuration(&root, &workspace)
            {
                return Err(format!(
                    "{} would change how Supercov builds the project but not how `cargo test` does; remove it",
                    planted.display()
                ));
            }
            let cache_started = Instant::now();
            let checked =
                check_rust_build(&workspace, &target_directory, &integrity.fingerprint.source);
            cache_read_ms = elapsed_ms(cache_started);
            // Only a build to be made needs to know the project's crates.
            let metadata = if checked.is_none() {
                crate::rust_project::project_metadata(&root)
            } else {
                None
            };
            Ok((inputs, sources, integrity, workspace, checked, metadata))
        });
        let (integrity_inputs, source_inputs, mut integrity, workspace, checked, metadata) = read?;
        // `SUPERCOV_MUTANTS=1` places weak mutation's value probes, and
        // lists the run's mutants with them: another instrumentation, with a
        // build cache of its own.
        let mutants = matches!(
            std::env::var("SUPERCOV_MUTANTS").as_deref().map(str::trim),
            Ok("1" | "true")
        );
        crate::rust_instrumenter::set_value_probes(mutants);
        let RustBuildKeys {
            build: mut build_cache_key,
            mut selection,
        } = rust_build_keys(
            &integrity,
            &integrity_inputs.execution_configuration,
            &request.command,
            tools,
        );
        crate::rust_cargo_configuration::recall_answers(&root);
        if mutants {
            build_cache_key.push_str("-mutants");
            selection.push_str("-mutants");
        } else if !crate::metric_selection::selected().branches {
            // A run that leaves branches out places none of their probes: a
            // build of its own.
            build_cache_key.push_str("-lines");
            selection.push_str("-lines");
        }

        let workspace_started = Instant::now();
        let cached = read_rust_build_cache(
            checked,
            &workspace,
            &build_cache_key,
            build_only.is_none().then_some(command),
        );
        let mut copy_ms = 0.0;
        let reused_build = cached.is_some();
        let mut project = if let Some(cached) = cached {
            let _ = writeln!(
                diagnostics,
                "[supercov] detected Rust; reusing authenticated instrumented workspace {}",
                workspace.display()
            );
            PreparedRustProject {
                workspace_root: workspace.clone(),
                target_directory: target_directory.clone(),
                source_files: cached.source_files,
                crate_roots: Vec::new(),
                runtime_module: String::new(),
                manifest: cached.manifest,
                probes: cached.probes,
                preparation: Default::default(),
            }
        } else {
            open_target(&root, &target_directory).map_err(|error| error.to_string())?;
            let copy_started = Instant::now();
            let (workspace, replaced) =
                replace_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
            if let Some(replaced) = &replaced {
                keep_lockfile(&root, replaced, &workspace);
            }
            copy_ms = elapsed_ms(copy_started);
            let _ = writeln!(
                diagnostics,
                "[supercov] detected Rust; instrumenting isolated Cargo workspace {}",
                workspace.display()
            );
            let ambient = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
            let roots = crate::source_discovery::ExplicitSourceRoots::from_environment_in(
                &root, &workspace, &ambient,
            )
            .map_err(|error| error.to_string())?;
            // The target the command builds for decides which `#[cfg]` items
            // exist; when it cannot be read, every item is measured.
            let compilation = || {
                crate::rust_test_runner::cargo_invocation(&workspace, command)
                    .ok()
                    .and_then(|invocation| {
                        crate::rust_cargo_configuration::test_compilation(&workspace, &invocation)
                    })
                    .map(|(values, compiler)| {
                        (
                            Some(crate::rust_instrumenter::TargetCfg::new(&values)),
                            compiler,
                        )
                    })
                    .unwrap_or_default()
            };
            let project = prepare_with_compiler(
                &workspace,
                roots.as_ref(),
                compilation,
                Some((&root, &selection)),
                metadata.map(|metadata| (metadata, root.as_path())),
            )
            .map_err(|error| error.to_string())?;
            if !root.join("Cargo.lock").exists() {
                let _ = fs::write(workspace.join(NO_LOCKFILE), "");
            }
            if let Some(replaced) = replaced {
                // Cargo builds what is newer than it last built: what is as it
                // was keeps the time it had.
                if owns_target(&replaced, &target_directory) {
                    crate::workspace::keep_times(&replaced, &workspace);
                }
                // fault-site: rust-run.remove-replaced
                crate::lifecycle::remove_scratch_tree_deferred(&root, &replaced)
                    .map_err(|error| error.to_string())?;
            }
            project
        };
        claim_target(
            &workspace,
            &target_directory,
            &request.run_id,
            !reused_build,
        )
        .map_err(|error| error.to_string())?;
        project.target_directory = target_directory;
        let workspace_preparation_ms = elapsed_ms(workspace_started);
        let adapter_setup_ms = (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
        if phase_timing {
            let preparation = &project.preparation;
            let _ = writeln!(
                diagnostics,
                "[supercov] workspace timings cache-check={cache_read_ms:.1}ms copy={copy_ms:.1}ms metadata={:.1}ms discovery={:.1}ms instrument={:.1}ms runtime={:.1}ms reused-files={}",
                preparation.metadata_ms,
                preparation.discovery_ms,
                preparation.instrument_ms,
                preparation.runtime_ms,
                preparation.reused_files,
            );
        }

        if build_only.is_some() {
            let (artifacts, build_ms) = if reused_build {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] the instrumented build is already there: nothing to build"
                );
                (0, 0.0)
            } else {
                let built = crate::rust_test_runner::build_prepared_rust_tests(
                    &project,
                    command,
                    diagnostics,
                )
                .map_err(|error| error.to_string())?;
                write_rust_build_cache(
                    &root,
                    &workspace,
                    &build_cache_key,
                    &request.started_at,
                    &integrity.fingerprint.source,
                    &project.source_files,
                    &built.manifest,
                    &project.probes,
                    &built.artifact_files,
                )?;
                (built.artifact_files.len(), built.build_ms)
            };
            let carry = [
                crate::workspace::workspace_container(&root),
                project.target_directory.clone(),
            ]
            .into_iter()
            .map(|path| {
                path.strip_prefix(&root)
                    .expect("Supercov keeps its copies and target under the project")
                    .to_owned()
            })
            .collect();
            return Ok(RustRunOutcome::Prepared(PreparedRustBuild {
                carry,
                reused: reused_build,
                artifacts,
                workspace_preparation_ms,
                build_ms: (build_ms * 10.0).round() / 10.0,
            }));
        }

        let nextest = request
            .command
            .windows(2)
            .any(|pair| pair == ["nextest", "run"]);
        let _ = writeln!(
            diagnostics,
            "{}",
            if nextest {
                "[supercov] running cargo nextest with Supercov as its target runner, each attempt in its own process"
            } else {
                "[supercov] building once and running each libtest case and doctest in its own process"
            }
        );
        // What is in the copy now is Supercov's; what the command adds to
        // it or changes is the command's, and belongs in the project.
        // A test that starts a Rust Worker with `wrangler dev` finds
        // Supercov's `wrangler` first, which reads what the Worker ran into
        // that test's evidence. Prepared before the copy is taken stock of:
        // the configurations it points at Supercov's entry are Supercov's.
        let rust_workers = crate::rust_worker::CargoTestWorkers::prepare(
            &workspace,
            &workspace
                .join(".supercov/rust-evidence")
                .join(&request.run_id)
                .join("wrangler"),
        )?;
        integrity.git = git.said();
        let before = crate::workspace::workspace_output_baseline(&workspace)
            .map_err(|error| error.to_string())?;
        let mut events = crate::coverage_report::AttemptEvents::default();
        // Parse the text captured before the build while Cargo runs. The
        // command deadline covers the command alone, even if parsing ends last.
        let (run, expired, source_manifest) = std::thread::scope(|scope| {
            let inputs = crate::threads::spawn_scoped(scope, || source_inputs.manifest_kept(&root));
            let deadline = crate::child_signal_guard::Deadline::start(
                supervision.timeout,
                supervision.termination_grace,
            );
            let run = run_project_tests(
                &mut project,
                command,
                request,
                rust_workers.as_ref(),
                &runner_environment,
                crate::rust_test_runner::CaseOptions {
                    interval: supervision.diagnostic_interval,
                    timeout,
                    publish_on_cancel: true,
                },
                diagnostics,
                &mut events,
            );
            let expired = deadline.passed();
            drop(deadline);
            (
                run,
                expired,
                inputs.join().unwrap_or_else(crate::threads::rethrow),
            )
        });
        // Past the deadline the tests that ran are the run, and it ends as
        // a supervised command that timed out does.
        let mut run = match (run, expired) {
            (Ok(mut run), Some(milliseconds))
                if run.request.raw_results.iter().any(|raw| raw.role == "test") =>
            {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] command timed out after {milliseconds} ms: the tests still running were stopped, and no other was started"
                );
                run.exit_code = supercov_contracts::COMMAND_TIMEOUT_EXIT_CODE;
                run
            }
            (Ok(result), None) => result,
            // No test reported before the deadline: there is nothing to
            // publish, as for a supervised command.
            (_, Some(milliseconds)) => {
                return Err(format!(
                    "the test command exited {} before any test reported an outcome: it ran past SUPERCOV_COMMAND_TIMEOUT_MS ({milliseconds} ms), and no run was published",
                    supercov_contracts::COMMAND_TIMEOUT_EXIT_CODE
                ));
            }
            (Err(error), None) => return Err(error.to_string()),
        };
        if let Some(signal) = crate::child_signal_guard::cancelled() {
            run.exit_code = 128 + signal;
            let _ = writeln!(
                diagnostics,
                "[supercov] interrupted, saving partial Rust coverage for {}",
                request.run_id
            );
        }
        // A snapshot a test accepted, a report: they stayed in the copy, and
        // the project had the old ones or none.
        let outputs = crate::workspace::sync_outputs_of(
            crate::workspace::CommandOutputs::Rust,
            &root,
            &workspace,
            &before,
            &BTreeSet::new(),
        )
        .map_err(|error| error.to_string())?;
        // What stayed is the lockfile and the sources, which nobody asked
        // for: only what flowed back is said.
        for line in crate::workspace::describe_command_outputs(&outputs)
            .into_iter()
            .filter(|line| !line.contains("stayed in the isolated workspace"))
        {
            let _ = writeln!(diagnostics, "{line}");
        }
        // A harness filter can select another build of the same crate
        // next time. Cache which files Cargo compiled, but let each run
        // settle its own cfg gates from the processes that actually ran.
        // On a cache hit the next read will verify the same inputs and
        // binaries again, so leave their original fingerprints intact.
        if !reused_build {
            write_rust_build_cache(
                &root,
                &workspace,
                &build_cache_key,
                &request.started_at,
                &integrity.fingerprint.source,
                &project.source_files,
                &project.manifest,
                &project.probes,
                &run.artifact_files,
            )?;
        }
        crate::rust_cargo_configuration::keep_answers(&root);

        let publication_started = Instant::now();
        let archive_path = root
            .join(".supercov/work")
            .join(&request.run_id)
            .join("evidence.raw.gz");
        let mut entries = run.entries_with_events(&events);
        if mutants {
            let listed = crate::mutant_list::list_rust_run(
                &root,
                &run.request.manifest,
                project
                    .probes
                    .hits
                    .iter()
                    .filter_map(|id| id.strip_prefix("rs:value:").and(id.split_once('#')))
                    .map(|(site, _)| site.to_owned()),
            );
            entries.push(crate::evidence_archive::EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(&listed).expect("plain data serializes"),
            });
        }
        // A retry is still the same test. Count before moving the
        // records into the analysis that runs beside compression.
        let tests = run
            .request
            .raw_results
            .iter()
            .map(|result| result.test.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        let (raw, archived) =
            crate::lifecycle::archive_entries(entries, source_manifest, &archive_path)?;
        // Scratch of the copy, which no crash needs undone: synced, it took
        // every test's evidence to the disk with it.
        // fault-site: rust-run.discard-evidence
        crate::lifecycle::remove_scratch_tree_deferred(
            &root,
            &workspace
                .join(".supercov/rust-evidence")
                .join(&request.run_id),
        )
        .map_err(|error| error.to_string())?;
        crate::lifecycle::sweep_trash_in_background(&root);
        let evidence_publication_ms = elapsed_ms(publication_started);
        let timings = RunTimings {
            initialization_ms,
            workspace_preparation_ms,
            adapter_setup_ms,
            instrumented_build_ms: (run.build_ms * 10.0).round() / 10.0,
            test_command_ms: (run.execution_ms * 10.0).round() / 10.0,
            evidence_publication_ms,
        };
        let metadata = RunMetadata {
            id: request.run_id.clone(),
            started_at: request.started_at.clone(),
            duration_ms: elapsed_ms(total_started),
            command: request.command.clone(),
            test_exit_code: Some(run.exit_code),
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
            instrumented_build_cache: Some(InstrumentedBuildCache {
                key: build_cache_key,
                reused: reused_build,
            }),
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
        let run_directory = archived
            .publish(&root, &metadata, &archive_path)
            .map_err(|error| error.to_string())?;
        crate::source_manifest::write_test_times(&run_directory, &run.request.raw_results);
        // fault-site: rust-run.finalize
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        Ok(RustRunOutcome::Run(Box::new(DirectRustRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code: run.exit_code,
            tests,
            artifacts: run.artifacts,
            recovered_runs,
            metadata,
        })))
    })();
    if result.is_err() {
        let _ =
            remove_stored_tree_deferred(&root, &root.join(".supercov/work").join(&request.run_id));
        let workspace = cached_workspace_path(&root, &lock);
        let _ = remove_stored_tree_deferred(
            &root,
            &workspace
                .join(".supercov/rust-evidence")
                .join(&request.run_id),
        );
    }
    let release = lock.release().map_err(|error| error.to_string());
    crate::child_signal_guard::resume_cancellation();
    match (result, release) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link in the project is part of what identifies a run, by where it
    /// points; an empty directory adds nothing.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_project_is_part_of_its_identity() {
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-inputs-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='a'\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        let command = ["cargo".to_owned(), "test".to_owned()];
        let plain = collect_integrity_inputs(&root, &command).unwrap();
        std::os::unix::fs::symlink("lib.rs", root.join("src/alias.rs")).unwrap();
        let linked = collect_integrity_inputs(&root, &command).unwrap();
        assert_ne!(format!("{plain:?}"), format!("{linked:?}"));
        // A listing, an entry, a directory below, or a link that cannot be
        // read fails the walk.
        for fault in [
            "fs.read_dir",
            "fs.read_dir entry",
            "fs.read_dir@3",
            "fs.read_link",
        ] {
            assert!(
                crate::fault::during(fault, || collect_integrity_inputs(&root, &command)).is_err(),
                "{fault}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn project(name: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-inputs-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".zig-cache/o")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        fs::write(root.join("rust-toolchain.toml"), "").unwrap();
        fs::write(root.join(".zig-cache/o/build.o"), "x").unwrap();
        fs::write(root.join(".gitignore"), ".zig-cache/\n").unwrap();
        root
    }

    /// What a build or a coverage run wrote is no input: a profile, and a
    /// directory Cargo marks by its info file, its lock or its cache tag. A
    /// link is an input by where it points; a FIFO is no input Supercov
    /// knows how to fingerprint.
    #[cfg(unix)]
    #[test]
    fn build_output_profiles_and_links_are_told_from_inputs() {
        let root = project("outputs");
        for (file, text) in [
            ("default.profraw", "x"),
            ("sub/merged.profdata", "x"),
            ("crate/target/.rustc_info.json", "{}"),
            ("crate/target/debug/a", "x"),
            ("locked/.cargo-lock", ""),
            ("locked/a", "x"),
            (
                "tagged/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\n# cargo\n",
            ),
            ("tagged/a", "x"),
            (
                "other/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            ),
        ] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), text).unwrap();
        }
        std::os::unix::fs::symlink("src/lib.rs", root.join("alias.rs")).unwrap();
        let mut inputs = ProjectInputs::default();
        collect_project_inputs(&root, &root, true, &mut inputs).unwrap();
        let ProjectInputs { files, links, .. } = inputs;
        let files = files
            .iter()
            .map(|file| file.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>();
        for left_out in [
            "default.profraw",
            "sub/merged.profdata",
            "crate/target/debug/a",
            "locked/a",
            "tagged/a",
        ] {
            assert!(
                !files.iter().any(|file| file == left_out),
                "{left_out}: {files:?}"
            );
        }
        assert!(
            files.contains(&"other/CACHEDIR.TAG".to_owned()),
            "{files:?}"
        );
        assert_eq!(links, ["alias.rs=>src/lib.rs"]);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.join("pipe"))
                .status()
                .unwrap()
                .success()
        );
        let refused =
            collect_project_inputs(&root, &root, true, &mut ProjectInputs::default()).unwrap_err();
        assert!(
            refused.contains("unsupported Rust project input"),
            "{refused}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_tree_of_generated_files_has_no_rust_inputs() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        for directory in ["member/.supercov", "member/.mcdc-pool", "member/.wrangler"] {
            let path = root.join(directory);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("generated.rs"), "").unwrap();
            fs::write(path.join("Cargo.toml"), "").unwrap();
            fs::write(path.join("cache.json"), "").unwrap();
        }
        let inputs = collect_integrity_inputs(root, &[]).unwrap();
        assert!(inputs.source_files.is_empty());
        assert!(inputs.test_files.is_empty());
        assert!(inputs.dependency_files.is_empty());
        assert!(inputs.configuration_files.is_empty());
    }

    #[test]
    fn gitignore_walk_skips_outputs_but_keeps_nested_sources_and_exceptions() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        for (file, contents) in [
            (".git/objects/data", ""),
            (".gitignore", "ignored/\n"),
            ("ignored/library.rs", ""),
            ("root_bg.wasm", ""),
            ("target/built.rs", ""),
            ("member/Cargo.toml", ""),
            ("member/Cargo.lock", ""),
            ("member/target/source.rs", ""),
            ("member/src/.gitignore", "*.rs\n!lib.rs\n"),
            ("member/src/lib.rs", ""),
            ("member/src/local.rs", ""),
            ("member/out/.rustc_info.json", ""),
            ("member/out/deps/generated.rs", ""),
            ("member/pkg/main_bg.wasm", ""),
            ("member/pkg/bindings.rs", ""),
            ("member/pkg-src/main_bg.wasm.txt", ""),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        let mut walked = ProjectInputs::default();
        collect_project_inputs(root, root, true, &mut walked).unwrap();
        let kept = kept_by_gitignore(root, walked.excluded).unwrap();
        for output in [".git", "target", "member/out", "member/pkg"] {
            assert!(
                !kept.iter().any(|path| path.starts_with(output)),
                "{output}"
            );
        }
        let inputs = collect_integrity_inputs(root, &["cargo".into(), "test".into()]).unwrap();
        assert_eq!(
            inputs.source_files,
            ["member/src/lib.rs", "member/target/source.rs"].map(PathBuf::from)
        );
        assert_eq!(inputs.test_files, inputs.source_files);
        assert_eq!(
            inputs.dependency_files,
            ["member/Cargo.lock", "member/Cargo.toml"].map(PathBuf::from)
        );
        assert_eq!(
            inputs.configuration_files,
            [
                ".gitignore",
                "member/pkg-src/main_bg.wasm.txt",
                "member/src/.gitignore",
                "root_bg.wasm"
            ]
            .map(PathBuf::from)
        );
    }

    /// A build cache the project's `.gitignore` excludes is no configuration:
    /// a run copied to CI, where it is absent, read as stale. Outside a git
    /// repository nothing is ignored.
    #[test]
    fn what_the_project_ignores_in_git_is_no_input() {
        let inside = project("git");
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&inside)
                .status()
                .unwrap()
                .success()
        );
        let inputs = collect_integrity_inputs(&inside, &["cargo".into(), "test".into()]).unwrap();
        let configuration = inputs
            .configuration_files
            .iter()
            .map(|file| file.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>();
        assert!(
            configuration.contains(&"rust-toolchain.toml".to_owned()),
            "{configuration:?}"
        );
        assert!(
            !configuration
                .iter()
                .any(|file| file.starts_with(".zig-cache")),
            "{configuration:?}"
        );
        let outside = project("plain");
        let inputs = collect_integrity_inputs(&outside, &["cargo".into(), "test".into()]).unwrap();
        assert!(
            inputs
                .configuration_files
                .iter()
                .any(|file| file.starts_with(".zig-cache")),
            "outside git nothing is ignored"
        );
        fs::remove_dir_all(&inside).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    fn rust_request(root: &Path, command: &[&str]) -> DirectRustRunRequest {
        DirectRustRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
        }
    }

    #[test]
    fn a_rust_run_refuses_an_empty_command() {
        let root = std::env::temp_dir().join("supercov-rust-empty-command-never-created");
        let error = run_direct_rust(&rust_request(&root, &[]), &mut Vec::new()).unwrap_err();
        assert_eq!(error, "test command must not be empty");
        assert!(!root.exists());
    }

    #[test]
    fn a_rust_run_stops_if_it_cannot_read_the_sources_to_fingerprint() {
        let root = project("capture-failure");
        fs::remove_file(root.join("rust-toolchain.toml")).unwrap();
        let request = rust_request(&root, &["cargo", "test"]);
        let fault = "fs.read#source-capture.capture.read";
        let result = crate::fault::during(fault, || run_direct_rust(&request, &mut Vec::new()));
        let error = result.unwrap_err();
        assert!(error.contains("injected fault at fs"), "{error}");
        assert!(!root.join(".supercov/runs").join(&request.run_id).exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// A run recovers the runs abandoned before it, says where preparing
    /// the workspace went when asked, and a command Cargo refuses leaves
    /// nothing of the run behind.
    #[test]
    fn a_run_says_what_it_recovered_and_how_long_preparing_took() {
        let root = project("recovered");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::remove_file(root.join("rust-toolchain.toml")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn one() -> u8 {\n    1\n}\n").unwrap();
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
        let request = rust_request(&root, &["cargo", "test", "--no-such-flag"]);
        let run = |timed: bool| {
            let mut diagnostics = Vec::new();
            assert!(run_direct_rust_timed(&request, &mut diagnostics, timed).is_err());
            String::from_utf8(diagnostics).unwrap()
        };
        let diagnostics = run(false);
        assert!(
            diagnostics.contains(&format!("recovered abandoned run(s): {abandoned}")),
            "{diagnostics}"
        );
        assert!(!diagnostics.contains("workspace timings"), "{diagnostics}");
        let diagnostics = run(true);
        assert!(
            !diagnostics.contains("recovered abandoned"),
            "{diagnostics}"
        );
        assert!(
            diagnostics.contains("[supercov] workspace timings cache-check="),
            "{diagnostics}"
        );
        assert!(!root.join(".supercov/work").join(&request.run_id).exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
