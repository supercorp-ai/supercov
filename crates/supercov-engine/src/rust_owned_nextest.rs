//! `cargo nextest run` for the owned Rust frontend.
//!
//! nextest already runs every test in a process of its own and honours
//! Cargo's target runner, so nothing about its scheduling, retries or output
//! has to be reproduced: nextest builds the instrumented workspace, lists it
//! and runs it exactly as the user asked, and this program is configured as
//! the target runner. Every attempt nextest launches passes through here,
//! gets an evidence directory of its own, and is recorded together with the
//! exact identity nextest exposes to runners (`NEXTEST_TEST_NAME`,
//! `NEXTEST_ATTEMPT`, `NEXTEST_BINARY_ID`, ...). The listing nextest produced
//! beforehand names every selected test, so a test that ran unrecorded, or
//! was listed but never ran, fails the run rather than thinning the report.
//!
//! A runner the user already configured for the target keeps running the
//! binaries: this program wraps it rather than replacing it.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use nextest_metadata::TestListSummary;
use serde::{Deserialize, Serialize};

use crate::{
    coverage_report::{ExecutionScope, RawTestResult, TestProvenance},
    rust_cargo_configuration::{RustCargoResolvedRunner, resolve_cargo_runner_plan},
    rust_project::PreparedRustProject,
    rust_runner_attempt::{
        RustRunnerInvocationIdentity, classify_rust_runner_environment,
        parse_nextest_version_output,
    },
    rust_test_runner::{
        CargoTestInvocation, RustTestRunnerError, build_environment,
        instrumented_stack_environment, io_error, nextest_list_invocation,
        nextest_version_arguments, relative_source, snapshot_reader,
    },
};

/// The first argument that makes this program nextest's target runner.
pub const RUNNER_MODE_ARGUMENT: &str = "__nextest-runner";
const PLAN_FILE: &str = "runner-plan.json";
const ATTEMPTS_DIRECTORY: &str = "attempts";

/// What the runner needs to know per target: the runner the user configured,
/// if any, which this program wraps.
#[derive(Debug, Serialize, Deserialize)]
struct RunnerPlan {
    /// The instrumentation the tests belong to, for their evidence.
    token: String,
    targets: Vec<RunnerTarget>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RunnerTarget {
    target: String,
    underlying: Option<RustCargoResolvedRunner>,
}

/// One attempt nextest launched, as the runner recorded it.
#[derive(Debug, Serialize, Deserialize)]
struct AttemptRecord {
    binary_id: String,
    test_name: String,
    attempt: usize,
    total_attempts: usize,
    runner_attempt_id: String,
    exit_code: i32,
    evidence: PathBuf,
    /// How long the attempt's process ran, launch to exit.
    duration_ms: u64,
}

/// Claim a unique location before running any test. The coordinator and
/// a user-configured target runner validate and record attempts identically.
struct PendingAttempt {
    identity: crate::rust_runner_attempt::NextestAttemptIdentity,
    evidence: PathBuf,
}

impl PendingAttempt {
    fn claim(
        root: &Path,
        identity: RustRunnerInvocationIdentity,
    ) -> Result<Option<Self>, RustTestRunnerError> {
        match identity {
            RustRunnerInvocationIdentity::CargoSingleAttempt => Err(RustTestRunnerError::Context(
                "the nextest runner was invoked without nextest's identity".into(),
            )),
            RustRunnerInvocationIdentity::NextestList(_) => Ok(None),
            RustRunnerInvocationIdentity::NextestAttempt(identity) => {
                let evidence =
                    claim_attempt(&root.join(ATTEMPTS_DIRECTORY), &identity.runner_attempt_id)?;
                Ok(Some(Self { identity, evidence }))
            }
        }
    }

    fn finish(self, exit_code: i32, duration_ms: u64) -> AttemptRecord {
        AttemptRecord {
            binary_id: self.identity.invocation.binary_id,
            test_name: self.identity.test_name,
            attempt: self.identity.retry + 1,
            total_attempts: self.identity.total_attempts,
            runner_attempt_id: self.identity.runner_attempt_id,
            exit_code,
            evidence: self.evidence,
            duration_ms,
        }
    }
}

/// A test binary nextest listed, joined to the Cargo target it was built from.
#[derive(Debug, Clone)]
struct NextestArtifact {
    executable: PathBuf,
    binary_name: String,
    kind: String,
    source: String,
}

pub struct NextestOutcome {
    pub results: Vec<RawTestResult>,
    pub artifact_files: Vec<PathBuf>,
    pub exit_code: i32,
    /// The crates a test's Worker returned a region for: `wrangler dev`
    /// built them, though the run's own build did not.
    pub built_crates: BTreeSet<String>,
    /// A test started a Worker with `wrangler dev --remote`.
    pub remote_workers: bool,
    /// The `wrangler dev` the tests started, by their notes.
    pub started_workers: Vec<String>,
}

// -------------------------------------------------------------- the engine

/// Run the user's `cargo nextest run` against the instrumented workspace with
/// this program as the target runner, and read back every attempt.
pub(crate) fn run_nextest(
    project: &PreparedRustProject,
    invocation: &CargoTestInvocation,
    root: &Path,
    run_id: &str,
    rust_workers: Option<&crate::rust_worker::CargoTestWorkers>,
    diagnostics: &mut dyn Write,
    events: &mut crate::coverage_report::AttemptEvents,
) -> Result<NextestOutcome, RustTestRunnerError> {
    // fault-site: rust-owned-nextest.attempts
    fs::create_dir_all(root.join(ATTEMPTS_DIRECTORY)).map_err(io_error)?;
    let program = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(io_error)?;
    // Resolve the compiler, targets and runners once for this invocation.
    // The version check, listing, graph and run all use the same flags.
    let resolved =
        resolve_cargo_runner_plan(&project.workspace_root, &project.workspace_root, invocation);
    let environment = build_environment(
        &project.target_directory,
        project.collector_directory().as_deref(),
        resolved.as_ref().ok(),
    );
    let cargo = |arguments: &[String]| {
        let mut command = Command::new(&invocation.program);
        command
            .args(arguments)
            .current_dir(&project.workspace_root)
            .env("CARGO_TARGET_DIR", &project.target_directory)
            .envs(environment.iter().cloned())
            .env(crate::rust_runtime::RUN_ID_ENV, run_id)
            // Every test process descends from this one, through this
            // program as nextest's runner: a test that starts `wrangler dev`
            // finds Supercov's first, as under `cargo test`.
            .envs(
                rust_workers
                    .iter()
                    .flat_map(|workers| workers.environment()),
            );
        command
    };

    // The identity contract is pinned to the nextest versions it was verified
    // against; anything else fails before a test runs.
    let version = cargo(&nextest_version_arguments(invocation))
        // fault-site: rust-owned-nextest.run-nextest.launch-output-1
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    if !version.status.success() {
        return Err(RustTestRunnerError::CargoFailed(combined_output(
            &version.stdout,
            &version.stderr,
        )));
    }
    // Read only when it is a release new enough to run test by test.
    let version = parse_nextest_version_output(&version.stdout)
        .map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
    let newer = crate::rust_runner_attempt::newer_than_checked(&version);
    if newer {
        writeln!(
            diagnostics,
            "[supercov] cargo-nextest {version} is newer than the releases Supercov is tested with; it runs as they do, and a test it does not name to its runner stops the run"
        )
        .map_err(|error| RustTestRunnerError::Io(error.to_string()))?;
    }

    // The target runner configuration: one entry per target nextest may run
    // for, each wrapping whatever runner the user had configured.
    let plan = resolved.map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
    let runner_plan = RunnerPlan {
        token: project.probes.token.clone(),
        targets: plan
            .targets
            .iter()
            .map(|target| RunnerTarget {
                target: target.target.clone(),
                underlying: target
                    .underlying_runner
                    .as_ref()
                    .map(|runner| runner.resolve(&project.workspace_root)),
            })
            .collect(),
    };
    // fault-site: rust-owned-nextest.write-plan
    fs::write(
        root.join(PLAN_FILE),
        serde_json::to_vec(&runner_plan).expect("plain data serializes"),
    )
    .map_err(io_error)?;
    let runner_configuration = runner_configuration_arguments(&program, root, &runner_plan)?;

    // The listing: every test nextest selected, per binary, before any runs.
    let listing = nextest_list_invocation(invocation)?;
    let mut list_arguments = listing.arguments;
    list_arguments.extend(runner_configuration.iter().cloned());
    if !listing.runner_arguments.is_empty() {
        list_arguments.push("--".into());
        list_arguments.extend(listing.runner_arguments);
    }
    let listed = cargo(&list_arguments)
        // fault-site: rust-owned-nextest.run-nextest.launch-output-2
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    if !listed.status.success() {
        return Err(RustTestRunnerError::CargoFailed(combined_output(
            &listed.stdout,
            &listed.stderr,
        )));
    }
    let catalog =
        TestListSummary::parse_json(String::from_utf8_lossy(&listed.stdout)).map_err(|error| {
            RustTestRunnerError::CargoJson(format!("invalid nextest test listing: {error}"))
        })?;
    // Let nextest build and select packages in its own workspace first.
    // Reuse only this listing, never a build from a previous run. For the
    // supported native case the graph nextest needs is Cargo metadata with
    // all features and the selected platform. It is also our source map from
    // package IDs to test files.
    let reuse = catalog
        .rust_build_meta
        .platforms
        .as_ref()
        .filter(|platforms| platforms.targets.is_empty())
        .filter(|_| !newer)
        .zip(listing.reuse_options);
    let mut metadata_arguments = listing.metadata_arguments;
    if let Some((platforms, _)) = &reuse {
        metadata_arguments.extend([
            "--all-features".into(),
            "--filter-platform".into(),
            platforms.host.platform.triple.clone(),
        ]);
        metadata_arguments.extend(runner_configuration.iter().cloned());
    } else {
        metadata_arguments.push("--no-deps".into());
    }
    let metadata = cargo(&metadata_arguments)
        // fault-site: rust-owned-nextest.run-nextest.launch-output-3
        .launch_output()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    if !metadata.status.success() {
        return Err(RustTestRunnerError::CargoFailed(combined_output(
            &metadata.stdout,
            &metadata.stderr,
        )));
    }
    let graph = metadata.stdout;
    let metadata: CargoMetadataOutput = serde_json::from_slice(&graph).map_err(|error| {
        RustTestRunnerError::CargoJson(format!("invalid Cargo metadata: {error}"))
    })?;
    let artifacts = nextest_artifacts(
        &project.workspace_root,
        &project.target_directory,
        &catalog,
        &metadata,
    )?;

    // The run itself, streaming nextest's own output.
    let command = invocation.command_position();
    #[cfg(unix)]
    let local = if reuse.is_some()
        && runner_plan
            .targets
            .iter()
            .all(|target| target.underlying.is_none())
    {
        Some(LocalRunner::install(root)?)
    } else {
        None
    };
    #[cfg(unix)]
    let runner_configuration = match &local {
        Some(runner) => {
            // The listing already checked the target names and UTF-8 paths.
            // A native runner needs only the address of this run's socket.
            let argv =
                serde_json::json!([root.join("runner"), runner.directory.path().join("control")]);
            runner_plan
                .targets
                .iter()
                .flat_map(|target| {
                    let triple = serde_json::Value::from(target.target.as_str());
                    ["--config".into(), format!("target.{triple}.runner={argv}")]
                })
                .collect()
        }
        None => runner_configuration,
    };
    let mut run_arguments = invocation.arguments[..command + 2].to_vec();
    run_arguments.extend(runner_configuration.iter().cloned());
    if let Some((_, options)) = reuse {
        let binaries = nextest_metadata::BinaryListSummary {
            rust_build_meta: catalog.rust_build_meta.clone(),
            rust_binaries: catalog
                .rust_suites
                .iter()
                .map(|(id, suite)| (id.clone(), suite.binary.clone()))
                .collect(),
        };
        let graph_path = root.join("graph.json");
        let binary_path = root.join("binaries.json");
        // fault-site: rust-owned-nextest.write-graph
        fs::write(&graph_path, graph).map_err(io_error)?;
        // fault-site: rust-owned-nextest.write-binaries
        fs::write(
            &binary_path,
            serde_json::to_vec(&binaries).expect("plain data serializes"),
        )
        .map_err(io_error)?;
        run_arguments.extend([
            "--cargo-metadata".into(),
            graph_path.to_string_lossy().into_owned(),
            "--binaries-metadata".into(),
            binary_path.to_string_lossy().into_owned(),
        ]);
        run_arguments.extend(options);
    } else {
        run_arguments.extend(invocation.arguments[command + 2..].iter().cloned());
    }
    if !invocation.runner_arguments.is_empty() {
        run_arguments.push("--".into());
        run_arguments.extend(invocation.runner_arguments.iter().cloned());
    }
    let standard = || {
        let status = crate::child_signal_guard::status(&mut cargo(&run_arguments))
            .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
        Ok::<_, RustTestRunnerError>((status, read_attempts(&root.join(ATTEMPTS_DIRECTORY))?))
    };
    #[cfg(unix)]
    let (status, mut records) = match local {
        Some(runner) => runner.run(root, &runner_plan.token, &mut cargo(&run_arguments))?,
        None => standard()?,
    };
    #[cfg(not(unix))]
    let (status, mut records) = standard()?;
    let exit_code = status.code().unwrap_or(1);

    // Every attempt the runner recorded, checked against the listing.
    let selected = catalog
        .rust_suites
        .iter()
        .flat_map(|(binary_id, suite)| {
            suite
                .test_cases
                .iter()
                .filter(|(_, case)| case.filter_match.is_match())
                .map(move |(name, _)| (binary_id.to_string(), name.to_string()))
        })
        .collect::<BTreeSet<_>>();

    records.sort_by(|left, right| {
        (&left.binary_id, &left.test_name, left.attempt).cmp(&(
            &right.binary_id,
            &right.test_name,
            right.attempt,
        ))
    });
    let mut seen = BTreeSet::new();
    let mut ran = BTreeSet::new();
    let mut built_crates = BTreeSet::new();
    let mut remote_workers = false;
    let mut started_workers = Vec::new();
    let mut pending = Vec::with_capacity(records.len());
    let snapshot = snapshot_reader(project);
    for record in records {
        let key = (record.binary_id.clone(), record.test_name.clone());
        if !selected.contains(&key) {
            return Err(RustTestRunnerError::Context(format!(
                "nextest ran a test its listing did not select: {} {}",
                record.binary_id, record.test_name
            )));
        }
        if !seen.insert((key.clone(), record.attempt)) {
            return Err(RustTestRunnerError::Context(format!(
                "nextest attempt {} of {} {} was recorded twice",
                record.attempt, record.binary_id, record.test_name
            )));
        }
        ran.insert(key);
        // Selected, so listed, and every listed binary is an artifact.
        let artifact = &artifacts[&record.binary_id];
        let test_id = format!("{}::{}", artifact.source, record.test_name);
        let passed = record.exit_code == 0;
        if !passed {
            writeln!(
                diagnostics,
                "[supercov] Rust test failed on attempt {}: {test_id}",
                record.attempt
            )
            .map_err(io_error)?;
        }
        let attempt_id = format!("{run_id}:{}:{}", record.runner_attempt_id, record.attempt);
        if rust_workers.is_some() {
            remote_workers |= crate::rust_worker::started_remote(&record.evidence);
            started_workers.extend(crate::rust_worker::started_worker_configs(&record.evidence));
            built_crates.extend(
                crate::rust_worker::materialize_worker_windows(
                    &record.evidence,
                    &project.probes.token,
                )
                .map_err(RustTestRunnerError::Io)?,
            );
        }
        pending.push((record, attempt_id, test_id, artifact, passed));
    }
    // Each attempt now has its own complete evidence directory. Read
    // them in parallel, keeping the order of the validated attempts.
    let results = crate::threads::parallel_map(
        &pending,
        |(record, attempt_id, test_id, artifact, passed)| {
            let (evidence, references) = snapshot(&record.evidence, attempt_id)?;
            let passed = *passed;
            Ok((
                RawTestResult {
                    duration_ms: Some(record.duration_ms),
                    span: None,
                    test_id: Some(test_id.clone()),
                    scope: Some(ExecutionScope {
                        version: 1,
                        run_id: run_id.into(),
                        worker_id: format!("nextest-{}", record.binary_id),
                        test_id: test_id.clone(),
                        test_key: test_id.clone(),
                        retry: record.attempt - 1,
                        attempt_id: attempt_id.clone(),
                    }),
                    test: test_id.clone(),
                    test_file: Some(artifact.source.clone()),
                    title: Some(record.test_name.clone()),
                    retry: Some(record.attempt - 1),
                    status: Some(if passed { "passed" } else { "failed" }.into()),
                    expected_status: Some("passed".into()),
                    flaky: passed && record.attempt > 1,
                    provenance: TestProvenance {
                        runner: "nextest".into(),
                        kind: artifact.kind.clone(),
                        project: Some(artifact.binary_name.clone()),
                        source: "supercov-owned-process-per-test".into(),
                        tags: Vec::new(),
                    },
                    role: "test".into(),
                    attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
                    phases: evidence.phases,
                    runtime: vec![evidence.snapshot],
                    browser: Vec::new(),
                    server: Vec::new(),
                },
                references,
            ))
        },
    )
    .into_iter()
    .collect::<Result<Vec<_>, RustTestRunnerError>>()?;
    let results = results
        .into_iter()
        .map(|(raw, references)| {
            events.keep(&raw, references);
            raw
        })
        .collect();
    // nextest stops early on a failure when asked to; then a listed test that
    // never ran is expected, and the exit code already says so.
    if exit_code == 0 {
        let missing = selected
            .difference(&ran)
            .map(|(binary_id, name)| format!("{binary_id} {name}"))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(RustTestRunnerError::Context(format!(
                "nextest listed {} test(s) it never ran through the runner: {}",
                missing.len(),
                missing.join(", ")
            )));
        }
    }
    Ok(NextestOutcome {
        results,
        built_crates,
        remote_workers,
        started_workers,
        artifact_files: artifacts
            .into_values()
            .map(|artifact| artifact.executable)
            .collect(),
        exit_code,
    })
}

/// A single coordinator handles nextest's identity checks. Test binaries
/// still run in separate processes, launched by the target runner, and wait
/// for their own children. No project code runs in the coordinator.
#[cfg(unix)]
struct LocalRunner {
    directory: tempfile::TempDir,
    listener: std::os::unix::net::UnixListener,
}

#[cfg(unix)]
impl LocalRunner {
    fn socket_io<T>(
        site: &str,
        call: impl FnOnce() -> std::io::Result<T>,
    ) -> Result<T, RustTestRunnerError> {
        crate::fault::io(site, std::io::ErrorKind::Other, call).map_err(io_error)
    }

    fn install(root: &Path) -> Result<Self, RustTestRunnerError> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Unix socket paths have a small system limit. The checkout and
        // evidence paths can easily be longer than the limit.
        let directory = Self::socket_io("nextest-socket-directory", || {
            tempfile::Builder::new()
                .prefix("supercov-")
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")
        })?;
        let listener = Self::socket_io("nextest-socket-bind", || {
            std::os::unix::net::UnixListener::bind(directory.path().join("control"))
        })?;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true).mode(0o700);
        // The socket needs a short path, but /tmp need not be executable.
        // fault-site: rust-owned-nextest.open-launcher
        let mut helper = fs::open_with(&options, root.join("runner")).map_err(io_error)?;
        // fault-site: rust-owned-nextest.write-launcher
        fs::write_all(
            &mut helper,
            include_bytes!(concat!(env!("OUT_DIR"), "/nextest-launcher")),
        )
        .map_err(io_error)?;
        Ok(Self {
            directory,
            listener,
        })
    }

    // A final empty field distinguishes a complete request from a
    // launcher interrupted while sending its identity.
    fn environment(input: &[u8]) -> Result<Vec<(OsString, OsString)>, RustTestRunnerError> {
        use std::os::unix::ffi::OsStrExt;
        let incomplete = || RustTestRunnerError::Context("incomplete nextest identity".into());
        let body = input.strip_suffix(&[0, 0]).ok_or_else(incomplete)?;
        let fields = body.split(|b| *b == 0).collect::<Vec<_>>();
        let (pairs, rest) = fields.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(incomplete());
        }
        let owned = |field: &[u8]| std::ffi::OsStr::from_bytes(field).to_owned();
        Ok(pairs
            .iter()
            .map(|[key, value]| (owned(key), owned(value)))
            .collect())
    }

    fn serve(
        listener: std::os::unix::net::UnixListener,
        root: &Path,
        token: &str,
        stop: &std::os::unix::net::UnixStream,
    ) -> Result<Vec<AttemptRecord>, RustTestRunnerError> {
        use rustix::event::{PollFd, PollFlags, poll};
        use std::io::Read;
        use std::os::unix::ffi::OsStrExt;
        let mut records = Vec::new();
        let mut fds = [
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(&listener, PollFlags::IN),
        ];
        loop {
            Self::socket_io("nextest-socket-poll", || {
                rustix::io::retry_on_intr(|| poll(&mut fds, None)).map_err(Into::into)
            })?;
            if !fds[0].revents().is_empty() {
                break;
            }
            let (mut client, _) = Self::socket_io("nextest-socket-accept", || listener.accept())?;
            Self::socket_io("nextest-socket-timeout", || {
                client.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            })?;
            let mut input = Vec::new();
            Self::socket_io("nextest-socket-read", || {
                Read::by_ref(&mut client)
                    .take(4 * 1024 * 1024)
                    .read_to_end(&mut input)
            })?;
            let environment = Self::environment(&input)?;
            let identity =
                crate::rust_runner_attempt::classify_rust_runner_environment_from(environment)
                    .map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
            let mut reply = Vec::new();
            if let Some(attempt) = PendingAttempt::claim(root, identity)? {
                reply.extend_from_slice(attempt.evidence.as_os_str().as_bytes());
                reply.push(0);
                // Both environment variables point to this attempt's directory.
                let [(general, _), (specific, _)] =
                    crate::rust_runtime::evidence_environment(token, &attempt.evidence);
                reply.extend_from_slice(general.as_bytes());
                reply.push(0);
                reply.extend_from_slice(specific.as_bytes());
                reply.push(0);
                records.push(attempt);
            } else {
                // A listing receives no evidence environment.
                reply.push(0);
            }
            Self::socket_io("nextest-socket-write", || client.write_all(&reply))?;
        }
        records
            .into_iter()
            .map(|attempt| {
                // fault-site: rust-owned-nextest.read-exit
                let bytes = fs::read(attempt.evidence.with_extension("exit")).map_err(io_error)?;
                let data: [u8; 12] = bytes.try_into().map_err(|_| {
                    RustTestRunnerError::Context("incomplete nextest exit record".into())
                })?;
                Ok(attempt.finish(
                    i32::from_le_bytes(data[..4].try_into().unwrap()),
                    u64::from_le_bytes(data[4..].try_into().unwrap()),
                ))
            })
            .collect()
    }

    fn run(
        self,
        root: &Path,
        token: &str,
        command: &mut Command,
    ) -> Result<(std::process::ExitStatus, Vec<AttemptRecord>), RustTestRunnerError> {
        // Closing the peer wakes the coordinator even if the socket path
        // was removed or the child could not be started.
        let (stop, peer) =
            Self::socket_io("nextest-socket-pair", std::os::unix::net::UnixStream::pair)?;
        std::thread::scope(|scope| {
            let controller = scope.spawn(|| Self::serve(self.listener, root, token, &stop));
            let status = crate::child_signal_guard::status(command);
            drop(peer);
            let records = controller.join().expect("nextest coordinator")?;
            Ok((
                status.map_err(|error| RustTestRunnerError::Launch(error.to_string()))?,
                records,
            ))
        })
    }
}

/// `--config target.<triple>.runner=[...]` for every target of the plan: this
/// program in runner mode, told where to record and which target it serves.
fn runner_configuration_arguments(
    program: &Path,
    root: &Path,
    plan: &RunnerPlan,
) -> Result<Vec<String>, RustTestRunnerError> {
    let json = |value: &str| serde_json::Value::from(value).to_string();
    let program = json(program.to_str().ok_or_else(|| {
        RustTestRunnerError::Context("the Supercov executable path is not UTF-8".into())
    })?);
    let root = json(root.to_str().ok_or_else(|| {
        RustTestRunnerError::Context("the nextest evidence root is not UTF-8".into())
    })?);
    let marker = json(RUNNER_MODE_ARGUMENT);
    let mut arguments = Vec::with_capacity(plan.targets.len() * 2);
    let mut seen = BTreeSet::new();
    for target in &plan.targets {
        if !seen.insert(target.target.as_str()) {
            return Err(RustTestRunnerError::Context(format!(
                "the Cargo runner plan names target {} twice",
                target.target
            )));
        }
        let triple = json(&target.target);
        arguments.push("--config".into());
        arguments.push(format!(
            "target.{triple}.runner=[{program},{marker},{root},{triple}]"
        ));
    }
    if arguments.is_empty() {
        return Err(RustTestRunnerError::Context(
            "the Cargo runner plan selected no targets".into(),
        ));
    }
    Ok(arguments)
}

/// Whether a test binary nextest calls `nextest_kind` is built from a Cargo
/// target of `cargo_kind`. nextest names a library's test binary `lib`
/// whatever crate types the library declares: a `cdylib`-only crate (a
/// Worker, a wasm library) is `lib` to nextest and `cdylib` to Cargo.
fn built_as(nextest_kind: &str, cargo_kind: &str) -> bool {
    nextest_kind == cargo_kind
        || nextest_kind == "lib"
            && matches!(
                cargo_kind,
                "lib" | "rlib" | "dylib" | "cdylib" | "staticlib"
            )
}

/// Join nextest's listing to Cargo's metadata: each binary to the target it
/// was built from, and so to the source file its tests are attributed to.
fn nextest_artifacts(
    workspace_root: &Path,
    target_directory: &Path,
    catalog: &TestListSummary,
    metadata: &CargoMetadataOutput,
) -> Result<BTreeMap<String, NextestArtifact>, RustTestRunnerError> {
    // fault-site: rust-owned-nextest.nextest-artifacts
    let canonical_target = fs::canonicalize(target_directory).map_err(io_error)?;
    let packages = metadata
        .packages
        .iter()
        .map(|package| (package.id.as_str(), package))
        .collect::<BTreeMap<_, _>>();
    let mut artifacts = BTreeMap::new();
    for (binary_id, suite) in &catalog.rust_suites {
        let binary_id = binary_id.to_string();
        if suite.binary.binary_id.to_string() != binary_id {
            return Err(RustTestRunnerError::CargoJson(format!(
                "nextest suite key disagrees with binary identity {binary_id}"
            )));
        }
        let package = packages
            .get(suite.binary.package_id.as_str())
            .ok_or_else(|| {
                RustTestRunnerError::CargoJson(format!(
                    "nextest binary {binary_id} names an unknown Cargo package {}",
                    suite.binary.package_id
                ))
            })?;
        if package.name != suite.package_name {
            return Err(RustTestRunnerError::CargoJson(format!(
                "nextest binary {binary_id} package name disagrees with Cargo metadata"
            )));
        }
        let mut targets = package.targets.iter().filter(|target| {
            target.name == suite.binary.binary_name
                && target
                    .kind
                    .iter()
                    .any(|kind| built_as(suite.binary.kind.as_str(), kind))
        });
        let target = targets.next().ok_or_else(|| {
            RustTestRunnerError::CargoJson(format!(
                "nextest binary {binary_id} has no exact Cargo metadata target"
            ))
        })?;
        if targets.next().is_some() {
            return Err(RustTestRunnerError::CargoJson(format!(
                "nextest binary {binary_id} ambiguously matches Cargo metadata targets"
            )));
        }
        let executable =
            fs::canonicalize(suite.binary.binary_path.as_std_path()).map_err(io_error)?;
        if !executable.starts_with(&canonical_target)
            || !fs::metadata(&executable).is_ok_and(|metadata| metadata.is_file())
        {
            return Err(RustTestRunnerError::UnsafeArtifact(
                executable.display().to_string(),
            ));
        }
        let source = fs::canonicalize(&target.src_path).map_err(io_error)?;
        artifacts.insert(
            binary_id,
            NextestArtifact {
                executable,
                binary_name: suite.binary.binary_name.clone(),
                kind: if suite.binary.kind.as_str() == "test" {
                    "integration".into()
                } else {
                    "unit".into()
                },
                source: relative_source(workspace_root, &source)?,
            },
        );
    }
    if artifacts.is_empty() {
        return Err(RustTestRunnerError::CargoJson(
            "nextest listed no test binaries".into(),
        ));
    }
    Ok(artifacts)
}

fn read_attempts(directory: &Path) -> Result<Vec<AttemptRecord>, RustTestRunnerError> {
    let mut records = Vec::new();
    // fault-site: rust-owned-nextest.read-attempts
    for entry in fs::read_dir(directory).map_err(io_error)? {
        let path = entry.map_err(io_error)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            records.push(serde_json::from_slice(&fs::read(&path).map_err(io_error)?)?);
        }
    }
    Ok(records)
}

fn combined_output(stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(stderr),
        String::from_utf8_lossy(stdout)
    )
    .trim()
    .to_owned()
}

// -------------------------------------------------------------- the runner

/// This program as nextest's target runner: `__nextest-runner <root> <target>
/// <binary> <arguments...>`. A list pass runs the binary untouched; an attempt
/// runs it under an evidence directory of its own and records the identity
/// nextest supplied.
pub fn nextest_runner(arguments: Vec<OsString>) -> i32 {
    match nextest_runner_inner(arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("[supercov] {error}");
            2
        }
    }
}

fn nextest_runner_inner(arguments: Vec<OsString>) -> Result<i32, RustTestRunnerError> {
    let mut arguments = arguments.into_iter();
    let (Some(root), Some(target), Some(binary)) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        return Err(RustTestRunnerError::Context(
            "the nextest runner needs an evidence root, a target and a binary".into(),
        ));
    };
    let root = PathBuf::from(root);
    let target = target.into_string().map_err(|_| {
        RustTestRunnerError::Context("the nextest runner target is not UTF-8".into())
    })?;
    let rest = arguments.collect::<Vec<_>>();
    let plan: RunnerPlan =
        serde_json::from_slice(&fs::read(root.join(PLAN_FILE)).map_err(io_error)?)?;
    let planned = plan
        .targets
        .iter()
        .find(|candidate| candidate.target == target)
        .ok_or_else(|| {
            RustTestRunnerError::Context(format!(
                "the nextest runner was invoked for an unplanned target: {target}"
            ))
        })?;
    let mut command = match &planned.underlying {
        Some(underlying) => {
            let mut command = Command::new(&underlying.program);
            command.args(&underlying.arguments).arg(&binary);
            command
        }
        None => Command::new(&binary),
    };
    command.args(&rest);
    let identity = classify_rust_runner_environment()
        .map_err(|error| RustTestRunnerError::Context(error.to_string()))?;
    let Some(attempt) = PendingAttempt::claim(&root, identity)? else {
        let status = command
            .launch_status()
            .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
        return Ok(exit_code(&status));
    };
    let record_path = attempt.evidence.with_extension("json");
    let started = std::time::Instant::now();
    let status = command
        .envs(instrumented_stack_environment())
        .envs(crate::rust_runtime::evidence_environment(
            &plan.token,
            &attempt.evidence,
        ))
        // fault-site: rust-owned-nextest.nextest-runner-inner
        .launch_status()
        .map_err(|error| RustTestRunnerError::Launch(error.to_string()))?;
    let code = exit_code(&status);
    let record = attempt.finish(code, started.elapsed().as_millis() as u64);
    fs::write(
        record_path,
        serde_json::to_vec(&record).expect("plain data serializes"),
    )
    .map_err(io_error)?;
    Ok(code)
}

/// The coordinator created the parent before launching nextest. Spread
/// attempts across it instead of searching from zero for every test. The
/// hash only suggests a starting place. Exclusive directory creation keeps
/// colliding attempts separate, and the record carries the full identity.
fn claim_attempt(directory: &Path, id: &str) -> Result<PathBuf, RustTestRunnerError> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    let mut slot = hasher.finish();
    loop {
        let path = directory.join(format!("{slot:016x}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                slot = slot.wrapping_add(1);
            }
            Err(error) => return Err(io_error(error)),
        }
    }
}

/// The child's exit code as nextest should see it: the code itself, or the
/// shell convention of 128 plus the signal that ended it.
fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

/// What `cargo metadata` says of the workspace members: enough to find the
/// source file behind each test binary nextest lists.
#[derive(Debug, Deserialize)]
pub(crate) struct CargoMetadataOutput {
    pub(crate) packages: Vec<CargoMetadataPackage>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CargoMetadataPackage {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) targets: Vec<CargoMetadataTarget>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CargoMetadataTarget {
    pub(crate) name: String,
    pub(crate) kind: Vec<String>,
    pub(crate) src_path: PathBuf,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A library's test binary is `lib` to nextest whatever crate type Cargo
    /// builds it as; any other kind must match by name.
    #[test]
    fn nextest_kinds_match_cargo_target_kinds() {
        for (nextest, cargo, built) in [
            ("lib", "lib", true),
            ("lib", "cdylib", true),
            ("lib", "staticlib", true),
            ("lib", "bin", false),
            ("test", "test", true),
            ("test", "lib", false),
            ("bin", "lib", false),
        ] {
            assert_eq!(built_as(nextest, cargo), built, "{nextest} {cargo}");
        }
    }

    /// nextest's listing joins Cargo's metadata only where every binary
    /// names its own key, a known package by its own name, exactly one
    /// target and an executable inside the target directory.
    #[test]
    fn nextest_binaries_join_cargo_targets_or_are_refused_by_name() {
        let root = std::env::temp_dir().join(format!(
            "supercov-nextest-join-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("target/debug/deps")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        fs::write(root.join("tests/it.rs"), "").unwrap();
        fs::write(root.join("target/debug/deps/tiny-1"), "").unwrap();
        fs::write(root.join("target/debug/deps/it-2"), "").unwrap();
        fs::write(root.join("outside"), "").unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let suite = |key: &str, name: &str, kind: &str, binary: &str| {
            json!({
                "package-name": "tiny",
                "binary-id": key,
                "binary-name": name,
                "package-id": "tiny-id",
                "kind": kind,
                "binary-path": root.join(binary),
                "build-platform": "target",
                "cwd": root,
                "status": "listed",
                "testcases": {}
            })
        };
        let listing = |suites: Value| {
            let text = json!({
                "rust-build-meta": {
                    "target-directory": root.join("target"),
                    "build-directory": root.join("target"),
                    "base-output-directories": ["debug"],
                    "non-test-binaries": {},
                    "build-script-out-dirs": {},
                    "build-script-info": {},
                    "linked-paths": [],
                    "platforms": {
                        "host": {
                            "platform": {"triple": "aarch64-apple-darwin", "target-features": "unknown"},
                            "libdir": {"status": "unavailable", "reason": "test"}
                        },
                        "targets": []
                    },
                    "target-platforms": [{"triple": "aarch64-apple-darwin", "target-features": "unknown"}],
                    "target-platform": null
                },
                "test-count": 0,
                "rust-suites": suites
            })
            .to_string();
            TestListSummary::parse_json(text).unwrap()
        };
        let metadata = |targets: Value, name: &str| -> CargoMetadataOutput {
            serde_json::from_value(json!({
                "packages": [{"id": "tiny-id", "name": name, "targets": targets}]
            }))
            .unwrap()
        };
        let targets = json!([
            {"name": "tiny", "kind": ["cdylib"], "src_path": root.join("src/lib.rs")},
            {"name": "it", "kind": ["test"], "src_path": root.join("tests/it.rs")}
        ]);
        let join = |catalog: &TestListSummary, metadata: &CargoMetadataOutput| {
            nextest_artifacts(&root, &root.join("target"), catalog, metadata)
        };
        let both = listing(json!({
            "tiny": suite("tiny", "tiny", "lib", "target/debug/deps/tiny-1"),
            "tiny::it": suite("tiny::it", "it", "test", "target/debug/deps/it-2")
        }));
        let joined = join(&both, &metadata(targets.clone(), "tiny")).unwrap();
        assert_eq!(joined["tiny"].kind, "unit");
        assert_eq!(joined["tiny"].source, "src/lib.rs");
        assert_eq!(joined["tiny::it"].kind, "integration");
        let refused = |catalog: TestListSummary, metadata: CargoMetadataOutput| match join(
            &catalog, &metadata,
        ) {
            Err(error) => error.to_string(),
            Ok(_) => "joined".into(),
        };
        let one = |suite: Value| listing(json!({ "tiny": suite }));
        let lib = suite("tiny", "tiny", "lib", "target/debug/deps/tiny-1");
        let mut unknown = lib.clone();
        unknown["package-id"] = "other-id".into();
        for (label, error, expected) in [
            (
                "key",
                refused(
                    one(suite("other", "tiny", "lib", "target/debug/deps/tiny-1")),
                    metadata(targets.clone(), "tiny"),
                ),
                "nextest suite key disagrees with binary identity tiny",
            ),
            (
                "package",
                refused(one(unknown), metadata(targets.clone(), "tiny")),
                "names an unknown Cargo package other-id",
            ),
            (
                "name",
                refused(one(lib.clone()), metadata(targets.clone(), "renamed")),
                "package name disagrees",
            ),
            (
                "target",
                refused(
                    one(suite("tiny", "gone", "lib", "target/debug/deps/tiny-1")),
                    metadata(targets.clone(), "tiny"),
                ),
                "has no exact Cargo metadata target",
            ),
            (
                "ambiguous",
                refused(
                    one(lib.clone()),
                    metadata(
                        json!([
                            {"name": "tiny", "kind": ["lib"], "src_path": root.join("src/lib.rs")},
                            {"name": "tiny", "kind": ["rlib"], "src_path": root.join("src/lib.rs")}
                        ]),
                        "tiny",
                    ),
                ),
                "ambiguously matches",
            ),
            (
                "outside",
                refused(
                    one(suite("tiny", "tiny", "lib", "outside")),
                    metadata(targets.clone(), "tiny"),
                ),
                "outside",
            ),
            (
                "empty",
                refused(listing(json!({})), metadata(targets.clone(), "tiny")),
                "nextest listed no test binaries",
            ),
        ] {
            assert!(error.contains(expected), "{label}: {error}");
        }
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runner_configuration_names_every_target_once() {
        let plan = RunnerPlan {
            token: "0123456789abcdef".into(),
            targets: vec![
                RunnerTarget {
                    target: "aarch64-apple-darwin".into(),
                    underlying: None,
                },
                RunnerTarget {
                    target: "x86_64-unknown-linux-gnu".into(),
                    underlying: Some(RustCargoResolvedRunner {
                        program: "/opt/qemu".into(),
                        arguments: vec!["--fast".into()],
                    }),
                },
            ],
        };
        let arguments = runner_configuration_arguments(
            Path::new("/opt/super cov/supercov"),
            Path::new("/work/.supercov/rust-evidence/run/nextest"),
            &plan,
        )
        .unwrap();
        assert_eq!(
            arguments,
            [
                "--config",
                "target.\"aarch64-apple-darwin\".runner=[\"/opt/super cov/supercov\",\"__nextest-runner\",\"/work/.supercov/rust-evidence/run/nextest\",\"aarch64-apple-darwin\"]",
                "--config",
                "target.\"x86_64-unknown-linux-gnu\".runner=[\"/opt/super cov/supercov\",\"__nextest-runner\",\"/work/.supercov/rust-evidence/run/nextest\",\"x86_64-unknown-linux-gnu\"]",
            ]
        );
        let duplicated = RunnerPlan {
            token: "0123456789abcdef".into(),
            targets: vec![
                RunnerTarget {
                    target: "aarch64-apple-darwin".into(),
                    underlying: None,
                },
                RunnerTarget {
                    target: "aarch64-apple-darwin".into(),
                    underlying: None,
                },
            ],
        };
        assert!(
            runner_configuration_arguments(Path::new("/s"), Path::new("/r"), &duplicated).is_err()
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let unreadable = Path::new(std::ffi::OsStr::from_bytes(b"/\xff"));
            let error = |program: &Path, root: &Path| {
                runner_configuration_arguments(program, root, &plan)
                    .unwrap_err()
                    .to_string()
            };
            assert!(error(unreadable, Path::new("/r")).contains("executable path is not UTF-8"));
            assert!(error(Path::new("/s"), unreadable).contains("evidence root is not UTF-8"));
        }
    }

    #[test]
    fn attempt_records_round_trip() {
        let record = AttemptRecord {
            binary_id: "fixture::suite".into(),
            test_name: "passes_on_retry".into(),
            attempt: 2,
            total_attempts: 2,
            runner_attempt_id: "run:fixture::suite$passes_on_retry".into(),
            exit_code: 0,
            evidence: "/r/attempts/00000003".into(),
            duration_ms: 7,
        };
        let decoded: AttemptRecord =
            serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(decoded.attempt, 2);
        assert_eq!(decoded.test_name, "passes_on_retry");
        assert_eq!(decoded.evidence, PathBuf::from("/r/attempts/00000003"));
    }

    #[test]
    fn a_plan_with_no_targets_configures_no_runner() {
        let error = runner_configuration_arguments(
            Path::new("/s"),
            Path::new("/r"),
            &RunnerPlan {
                targets: Vec::new(),
                token: "0123456789abcdef".into(),
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("selected no targets"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_child_ended_by_a_signal_exits_as_a_shell_reports_it() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_code(&std::process::ExitStatus::from_raw(3 << 8)), 3);
        // SIGKILL, as a test killed by the kernel's out-of-memory killer.
        assert_eq!(exit_code(&std::process::ExitStatus::from_raw(9)), 137);
        // Stopped by SIGSTOP: neither an exit code nor a terminating signal.
        assert_eq!(exit_code(&std::process::ExitStatus::from_raw(0x137f)), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_claim_that_cannot_be_created_is_an_error_not_a_retry() {
        // Nothing can create a directory in procfs, so the first claim fails with
        // an error other than an existing claim.
        let error = claim_attempt(Path::new("/proc/self"), "attempt").unwrap_err();
        assert!(matches!(error, RustTestRunnerError::Io(_)), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn nextest_launcher_refuses_incomplete_context_before_assigning_evidence() {
        use std::os::unix::net::UnixStream;
        for (request, expected) in [
            (b"NEXTEST\0".as_slice(), "incomplete nextest identity"),
            (b"NEXTEST\0\0", "incomplete nextest identity"),
            (b"NEXTEST\x002\0\0", "NEXTEST must equal 1"),
            (b"other\x001\0\0", "without nextest's identity"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let runner = LocalRunner::install(root.path()).unwrap();
            let (stop, _peer) = UnixStream::pair().unwrap();
            let mut client = UnixStream::connect(runner.directory.path().join("control")).unwrap();
            client.write_all(request).unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            let error = LocalRunner::serve(runner.listener, root.path(), "token", &stop)
                .err()
                .unwrap();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn nextest_launcher_checks_the_complete_exit_record() {
        let root = tempfile::tempdir().unwrap();
        let runner = LocalRunner::install(root.path()).unwrap();
        let socket = runner.directory.path().join("control");
        fs::create_dir(root.path().join(ATTEMPTS_DIRECTORY)).unwrap();
        let (stop, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            let controller =
                scope.spawn(|| LocalRunner::serve(runner.listener, root.path(), "token", &stop));
            use std::io::Read;
            let mut client = std::os::unix::net::UnixStream::connect(socket).unwrap();
            let mut fields = [
                "NEXTEST",
                "1",
                "NEXTEST_RUN_ID",
                "01234567-89ab-cdef-0123-456789abcdef",
                "NEXTEST_VERSION",
                "0.9.140",
                "NEXTEST_EXECUTION_MODE",
                "process-per-test",
                "NEXTEST_BINARY_ID",
                "example",
                "NEXTEST_TEST_NAME",
                "test",
                "NEXTEST_ATTEMPT",
                "1",
                "NEXTEST_TOTAL_ATTEMPTS",
                "1",
                "NEXTEST_ATTEMPT_ID",
                "01234567-89ab-cdef-0123-456789abcdef:example",
                "NEXTEST_STRESS_CURRENT",
                "none",
                "NEXTEST_STRESS_TOTAL",
                "none",
            ]
            .join("\0");
            fields.push_str("\0\0");
            client.write_all(fields.as_bytes()).unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            let mut reply = String::new();
            client.read_to_string(&mut reply).unwrap();
            let directory = Path::new(reply.split_once('\0').unwrap().0);
            fs::write(directory.with_extension("exit"), [1, 2]).unwrap();
            drop(peer);
            let error = controller.join().unwrap().err().unwrap();
            assert!(
                error.to_string().contains("incomplete nextest exit record"),
                "{error}"
            );
        });
    }

    #[test]
    fn metadata_keeps_the_options_that_choose_the_workspace() {
        let invocation = CargoTestInvocation {
            program: "cargo".into(),
            kind: crate::rust_test_runner::RustCargoCommandKind::NextestRun,
            arguments: [
                "+nightly",
                "nextest",
                "run",
                "--manifest-path",
                "member/Cargo.toml",
                "--config=net.offline=true",
                "--locked",
                "--retries",
                "2",
                "-Z",
                "unstable-options",
            ]
            .map(String::from)
            .to_vec(),
            runner_arguments: Vec::new(),
        };
        assert_eq!(
            nextest_list_invocation(&invocation)
                .unwrap()
                .metadata_arguments,
            [
                "+nightly",
                "metadata",
                "--format-version=1",
                "--manifest-path",
                "member/Cargo.toml",
                "--config=net.offline=true",
                "--locked",
                "-Z",
                "unstable-options",
            ]
        );
    }

    /// A one-crate workspace and a script standing in for Cargo that answers
    /// `nextest --version`, `nextest list`, `metadata` and `nextest run` from
    /// files the test writes: `<step>.out` is printed, `<step>.status` is the
    /// exit status, and `run.sh` is what `nextest run` does in place of
    /// running tests through the runner.
    #[cfg(unix)]
    struct FakeNextest {
        root: PathBuf,
        project: PreparedRustProject,
        cargo: PathBuf,
        evidence: PathBuf,
    }

    #[cfg(unix)]
    impl FakeNextest {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "supercov-fake-nextest-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n",
            )
            .unwrap();
            fs::write(
                root.join("src/lib.rs"),
                "pub fn one() -> i32 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test] fn alpha() { assert_eq!(super::one(), 1); }\n    #[test] fn beta() {}\n}\n",
            )
            .unwrap();
            let root = fs::canonicalize(&root).unwrap();
            let project = crate::rust_project::prepare_rust_project(&root, None).unwrap();
            let binary = project.target_directory.join("debug/deps/fixture-0123");
            fs::create_dir_all(binary.parent().unwrap()).unwrap();
            fs::write(&binary, "").unwrap();
            let fake = root.join("fake");
            fs::create_dir_all(&fake).unwrap();
            let cargo = fake.join("cargo");
            fs::write(
                &cargo,
                format!(
                    r#"#!/bin/sh
fake='{fake}'
printf '%s\n' "$*" >> "$fake/calls"
case "$*" in
  *"nextest --version"*) step=version ;;
  *"nextest list"*) step=list ;;
  *"nextest run"*) step=run ;;
  *metadata*) step=metadata ;;
esac
[ -f "$fake/$step.out" ] && cat "$fake/$step.out"
[ -f "$fake/$step.sh" ] && . "$fake/$step.sh"
exit "$(cat "$fake/$step.status" 2>/dev/null || echo 0)"
"#,
                    fake = fake.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
            let fixture = Self {
                evidence: root.join(".supercov/nextest"),
                root,
                project,
                cargo,
            };
            // The fake emits the external runner's JSON attempt records.
            // Keep it on that protocol even on a native Unix host.
            fs::create_dir_all(fixture.root.join(".cargo")).unwrap();
            fs::write(
                fixture.root.join(".cargo/config.toml"),
                "[target.'cfg(unix)']\nrunner = \"env\"\n",
            )
            .unwrap();
            fixture.answer(
                "version",
                "cargo-nextest 0.9.140\nrelease: 0.9.140\nhost: x86_64-unknown-linux-gnu\n",
            );
            fixture.list(&binary);
            fixture.answer(
                "metadata",
                &serde_json::json!({"packages": [{
                    "id": "path+file:///fixture#0.0.0",
                    "name": "fixture",
                    "targets": [
                        // A binary of the same name is not the library's
                        // test binary.
                        {"name": "fixture", "kind": ["bin"], "src_path": fixture.root.join("src/lib.rs")},
                        {"name": "fixture", "kind": ["lib"], "src_path": fixture.root.join("src/lib.rs")},
                    ],
                }]})
                .to_string(),
            );
            fixture
        }

        fn answer(&self, step: &str, output: &str) {
            fs::write(self.root.join("fake").join(format!("{step}.out")), output).unwrap();
        }

        fn fail(&self, step: &str, status: i32) {
            fs::write(
                self.root.join("fake").join(format!("{step}.status")),
                status.to_string(),
            )
            .unwrap();
        }

        /// The listing: `alpha` is selected and `beta` is filtered out.
        fn list(&self, binary: &Path) {
            self.answer(
                "list",
                &serde_json::json!({
                    "rust-build-meta": {
                        "target-directory": self.project.target_directory,
                        "platforms": {
                            "host": {
                                "platform": {"triple": "x86_64-unknown-linux-gnu", "target-features": "unknown"},
                                "libdir": {"status": "available", "path": "/lib"}
                            },
                            "targets": []
                        },
                        "base-output-directories": [],
                        "non-test-binaries": {},
                        "linked-paths": [],
                    },
                    "test-count": 2,
                    "rust-suites": {"fixture": {
                        "package-name": "fixture",
                        "binary-id": "fixture",
                        "binary-name": "fixture",
                        "package-id": "path+file:///fixture#0.0.0",
                        "kind": "lib",
                        "binary-path": binary,
                        "build-platform": "target",
                        "cwd": self.root,
                        "testcases": {
                            "tests::alpha": {"kind": "test", "ignored": false, "filter-match": {"status": "matches"}},
                            "tests::beta": {"kind": "test", "ignored": false, "filter-match": {"status": "mismatch", "reason": "string"}},
                        },
                    }},
                })
                .to_string(),
            );
        }

        /// `nextest run` records these attempts, as the runner would, and
        /// exits with `status`.
        fn runs(&self, attempts: &[(&str, usize, i32)], status: i32) {
            let mut script = String::new();
            for (index, (test, attempt, code)) in attempts.iter().enumerate() {
                let record = AttemptRecord {
                    binary_id: "fixture".into(),
                    test_name: (*test).into(),
                    attempt: *attempt,
                    total_attempts: 2,
                    runner_attempt_id: format!("fixture${test}"),
                    exit_code: *code,
                    evidence: self.evidence.join(format!("attempts/{index:08}")),
                    duration_ms: 1,
                };
                script.push_str(&format!(
                    "printf '%s' '{}' > '{}'\n",
                    serde_json::to_string(&record).unwrap(),
                    self.evidence
                        .join(format!("attempts/{index:08}.json"))
                        .display()
                ));
            }
            fs::write(self.root.join("fake/run.sh"), script).unwrap();
            self.fail("run", status);
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.root.join("fake/calls")).unwrap_or_default()
        }

        fn run(&self, arguments: &[&str]) -> (Result<NextestOutcome, RustTestRunnerError>, String) {
            let mut diagnostics = Vec::new();
            let outcome = self.run_into(arguments, &mut diagnostics);
            (outcome, String::from_utf8(diagnostics).unwrap())
        }

        fn run_into(
            &self,
            arguments: &[&str],
            diagnostics: &mut dyn std::io::Write,
        ) -> Result<NextestOutcome, RustTestRunnerError> {
            let mut command = vec![self.cargo.display().to_string()];
            command.extend(arguments.iter().map(|argument| (*argument).to_owned()));
            let invocation =
                crate::rust_test_runner::cargo_invocation(&self.root, &command).unwrap();
            run_nextest(
                &self.project,
                &invocation,
                &self.evidence,
                "run",
                None,
                diagnostics,
                &mut Default::default(),
            )
        }
    }

    #[cfg(unix)]
    impl Drop for FakeNextest {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).ok();
        }
    }

    #[cfg(unix)]
    #[test]
    fn nextest_attempts_are_read_back_against_its_listing() {
        let fake = FakeNextest::new();
        fake.runs(&[("tests::alpha", 1, 101), ("tests::alpha", 2, 0)], 0);
        let (outcome, diagnostics) = fake.run(&["nextest", "run", "--", "--exact"]);
        let outcome = outcome.unwrap();
        assert_eq!(outcome.exit_code, 0);
        let results = outcome
            .results
            .iter()
            .map(|result| (result.test.as_str(), result.status.as_deref(), result.flaky))
            .collect::<Vec<_>>();
        assert_eq!(
            results,
            [
                ("src/lib.rs::tests::alpha", Some("failed"), false),
                ("src/lib.rs::tests::alpha", Some("passed"), true),
            ]
        );
        assert!(
            diagnostics.contains("Rust test failed on attempt 1: src/lib.rs::tests::alpha"),
            "{diagnostics}"
        );
        // The arguments after `--` reach the binaries in the listing and in
        // the run alike.
        let calls = fake.calls();
        let list = calls
            .lines()
            .find(|line| line.contains("nextest list"))
            .unwrap();
        let run = calls
            .lines()
            .find(|line| line.contains("nextest run"))
            .unwrap();
        assert!(list.ends_with("-- --exact"), "{list}");
        assert!(run.ends_with("-- --exact"), "{run}");
        assert!(run.contains("--binaries-metadata"), "{run}");
        assert!(run.contains("--cargo-metadata"), "{run}");
        assert!(
            calls.contains("--all-features --filter-platform x86_64-unknown-linux-gnu"),
            "{calls}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_selected_test_nextest_never_ran_fails_a_passing_run_only() {
        let fake = FakeNextest::new();
        fake.runs(&[], 0);
        let error = fake.run(&["nextest", "run"]).0.err().unwrap();
        assert!(
            error.to_string().contains(
                "nextest listed 1 test(s) it never ran through the runner: fixture tests::alpha"
            ),
            "{error}"
        );
        // A run that stopped early on a failure leaves listed tests unrun.
        fake.runs(&[], 100);
        let outcome = fake.run(&["nextest", "run"]).0.unwrap();
        assert_eq!(outcome.exit_code, 100);
        assert!(outcome.results.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_attempt_the_listing_cannot_account_for_fails_the_run() {
        let fake = FakeNextest::new();
        fake.runs(&[("tests::beta", 1, 0)], 0);
        let error = fake.run(&["nextest", "run"]).0.err().unwrap();
        assert!(
            error
                .to_string()
                .contains("nextest ran a test its listing did not select: fixture tests::beta"),
            "{error}"
        );
        fake.runs(&[("tests::alpha", 1, 0), ("tests::alpha", 1, 0)], 0);
        let error = fake.run(&["nextest", "run"]).0.err().unwrap();
        assert!(
            error
                .to_string()
                .contains("nextest attempt 1 of fixture tests::alpha was recorded twice"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_nextest_step_stops_the_run_with_its_output() {
        for step in ["version", "list", "metadata"] {
            let fake = FakeNextest::new();
            fake.answer(step, &format!("{step} went wrong"));
            fake.fail(step, 101);
            let error = fake.run(&["nextest", "run"]).0.err().unwrap();
            assert!(
                matches!(&error, RustTestRunnerError::CargoFailed(output) if output == &format!("{step} went wrong")),
                "{step}: {error:?}"
            );
            assert!(!fake.calls().contains("nextest run"), "{step}");
        }
    }

    /// A version that does not read or is too old, a listing or metadata
    /// that is no JSON, and an attempt record that is none each stop the
    /// run with what was wrong.
    #[cfg(unix)]
    #[test]
    fn each_answer_nextest_or_cargo_gives_that_cannot_be_read_stops_the_run() {
        for (step, output, said) in [
            ("version", "nonsense\n", "cargo-nextest product identity"),
            (
                "version",
                "cargo-nextest 0.9.100\nrelease: 0.9.100\nhost: x86_64-unknown-linux-gnu\n",
                "older than 0.9.138",
            ),
            ("list", "not json", "invalid nextest test listing"),
            ("metadata", "not json", "invalid Cargo metadata"),
        ] {
            let fake = FakeNextest::new();
            fake.answer(step, output);
            let error = fake.run(&["nextest", "run"]).0.err().unwrap().to_string();
            assert!(error.contains(said), "{step}: {error}");
            assert!(!fake.calls().contains("nextest run"), "{step}");
        }
        let fake = FakeNextest::new();
        fs::write(
            fake.root.join("fake/run.sh"),
            format!(
                "mkdir -p '{0}/attempts' && printf 'not json' > '{0}/attempts/00000000.json'\n",
                fake.evidence.display()
            ),
        )
        .unwrap();
        assert!(fake.run(&["nextest", "run"]).0.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_nextest_newer_than_the_checked_releases_is_named() {
        let fake = FakeNextest::new();
        fake.answer(
            "version",
            "cargo-nextest 9.0.0\nrelease: 9.0.0\nhost: x86_64-unknown-linux-gnu\n",
        );
        fake.runs(&[("tests::alpha", 1, 0)], 0);
        let (outcome, diagnostics) = fake.run(&["nextest", "run"]);
        assert_eq!(outcome.unwrap().results.len(), 1);
        assert!(!fake.calls().contains("--binaries-metadata"));
        assert!(
            diagnostics
                .contains("cargo-nextest 9.0.0 is newer than the releases Supercov is tested with"),
            "{diagnostics}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_listed_binary_outside_a_file_is_refused() {
        let fake = FakeNextest::new();
        // A directory inside the target directory is no test binary.
        let directory = fake.project.target_directory.join("debug/deps/not-a-file");
        fs::create_dir_all(&directory).unwrap();
        fake.list(&directory);
        let error = fake.run(&["nextest", "run"]).0.err().unwrap();
        assert!(
            matches!(&error, RustTestRunnerError::UnsafeArtifact(path) if path.ends_with("not-a-file")),
            "{error:?}"
        );
    }

    /// Diagnostics that cannot be written.
    #[cfg(unix)]
    struct Closed;

    #[cfg(unix)]
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("closed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A line nextest's run must say -- a release newer than the checked
    /// ones, a failed attempt -- that cannot be written ends the run.
    #[cfg(unix)]
    #[test]
    fn a_line_the_run_cannot_write_ends_it() {
        let fake = FakeNextest::new();
        fake.answer(
            "version",
            "cargo-nextest 9.0.0\nrelease: 9.0.0\nhost: x86_64-unknown-linux-gnu\n",
        );
        assert!(matches!(
            fake.run_into(&["nextest", "run"], &mut Closed),
            Err(RustTestRunnerError::Io(_))
        ));
        let fake = FakeNextest::new();
        fake.runs(&[("tests::alpha", 1, 101)], 100);
        assert!(matches!(
            fake.run_into(&["nextest", "run"], &mut Closed),
            Err(RustTestRunnerError::Io(_))
        ));
    }

    /// A runner the user configured for the host is the one the plan wraps.
    #[cfg(unix)]
    #[test]
    fn a_configured_runner_is_wrapped_in_the_plan() {
        let fake = FakeNextest::new();
        fs::create_dir_all(fake.root.join(".cargo")).unwrap();
        fs::write(
            fake.root.join(".cargo/config.toml"),
            "[target.'cfg(unix)']\nrunner = \"/bin/echo\"\n",
        )
        .unwrap();
        fake.runs(&[("tests::alpha", 1, 0)], 0);
        let (outcome, _) = fake.run(&["nextest", "run"]);
        assert_eq!(outcome.unwrap().results.len(), 1);
        let plan = fs::read_to_string(fake.evidence.join(PLAN_FILE)).unwrap();
        assert!(plan.contains("/bin/echo"), "{plan}");
    }

    /// A listed binary or a target source that is not there, a source
    /// outside the workspace, and a target directory or attempt that cannot
    /// be read each stop the run.
    #[cfg(unix)]
    #[test]
    fn a_listing_whose_files_cannot_be_resolved_stops_the_run() {
        let fake = FakeNextest::new();
        fake.list(&fake.project.target_directory.join("debug/deps/gone"));
        assert!(matches!(
            fake.run(&["nextest", "run"]).0,
            Err(RustTestRunnerError::Io(_))
        ));
        for source in [fake.root.join("src/gone.rs"), PathBuf::from("/bin/sh")] {
            let fake = FakeNextest::new();
            fake.answer(
                "metadata",
                &serde_json::json!({"packages": [{
                    "id": "path+file:///fixture#0.0.0",
                    "name": "fixture",
                    "targets": [{"name": "fixture", "kind": ["lib"], "src_path": source}],
                }]})
                .to_string(),
            );
            assert!(
                fake.run(&["nextest", "run"]).0.is_err(),
                "{}",
                source.display()
            );
        }
        for fault in [
            "fs.canonicalize#rust-owned-nextest.nextest-artifacts",
            "fs.read_dir entry#rust-owned-nextest.read-attempts",
        ] {
            let fake = FakeNextest::new();
            fake.runs(&[("tests::alpha", 1, 0)], 0);
            let outcome = crate::fault::during(fault, || fake.run(&["nextest", "run"]).0);
            assert!(
                matches!(outcome, Err(RustTestRunnerError::Io(_))),
                "{fault}: {:?}",
                outcome.err()
            );
        }
    }

    /// The runner refuses a target that is no text and a plan that is no
    /// JSON before it starts anything.
    #[cfg(unix)]
    #[test]
    fn the_runner_refuses_a_target_or_plan_it_cannot_read() {
        use std::os::unix::ffi::OsStringExt;
        let root = std::env::temp_dir().join(format!(
            "supercov-nextest-runner-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let run =
            |target: OsString| nextest_runner(vec![root.clone().into(), target, "binary".into()]);
        assert_eq!(run(OsString::from_vec(b"bad-\xff".to_vec())), 2);
        fs::write(root.join(PLAN_FILE), "not json").unwrap();
        assert_eq!(run("x86_64".into()), 2);
        fs::remove_dir_all(root).unwrap();
    }
}
