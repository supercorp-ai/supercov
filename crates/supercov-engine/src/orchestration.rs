//! Language-neutral execution plans over the Rust process supervisor.
//!
//! Frontends prepare instrumentation and runtime shims, then provide explicit
//! commands. This layer owns ordering, fail-fast behavior, timings and the
//! single persistent signal guard across every external phase.

use crate::fault_fs as fs;
use std::{
    io::{SeekFrom, Write},
    path::Path,
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::process_supervision::{
    CommandSpec, ForwardedSignal, ProcessSupervisor, SupervisedResult, SupervisionError,
    SupervisionOptions,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseKind {
    Frontend,
    Build,
    Test,
}

#[derive(Debug, Clone)]
pub struct ExecutionPhase {
    pub name: String,
    pub kind: PhaseKind,
    pub command: CommandSpec,
}

#[derive(Debug, Clone)]
pub struct ExecutionPlan {
    pub preparation: Vec<ExecutionPhase>,
    pub test: ExecutionPhase,
}

#[derive(Debug)]
pub enum OrchestrationError {
    InvalidPlan(String),
    PhaseSetup { phase: String, reason: String },
    Supervision(SupervisionError),
}

impl std::fmt::Display for OrchestrationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPlan(reason) => write!(formatter, "invalid execution plan: {reason}"),
            Self::PhaseSetup { phase, reason } => {
                write!(formatter, "could not prepare {phase} phase: {reason}")
            }
            Self::Supervision(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for OrchestrationError {}

impl From<SupervisionError> for OrchestrationError {
    fn from(value: SupervisionError) -> Self {
        Self::Supervision(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseExecution {
    pub name: String,
    pub kind: PhaseKind,
    pub duration_ms: u64,
    pub result: SupervisedResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionResult {
    pub phases: Vec<PhaseExecution>,
    pub exit_code: i32,
    pub interrupted_signal: Option<ForwardedSignal>,
}

fn duration_milliseconds(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

const CAPTURED_OUTPUT_LIMIT: u64 = 1024 * 1024;

fn publish_captured_output(
    path: &Path,
    phase: &str,
    failed: bool,
    verbose: bool,
    keep_failed: bool,
    writer: &mut dyn Write,
) {
    if failed || verbose {
        let result = (|| -> std::io::Result<()> {
            let mut file = fs::open(path)?;
            let length = fs::file_metadata(&file)?.len();
            if length > CAPTURED_OUTPUT_LIMIT {
                fs::seek(&mut file, SeekFrom::End(-(CAPTURED_OUTPUT_LIMIT as i64)))?;
                writeln!(
                    writer,
                    "[supercov] {phase} output truncated to the final {} bytes",
                    CAPTURED_OUTPUT_LIMIT
                )?;
            }
            let mut buffer = Vec::with_capacity(length.min(CAPTURED_OUTPUT_LIMIT) as usize);
            fs::read_to_end_from(&mut file, &mut buffer)?;
            writer.write_all(&buffer)?;
            writer.flush()
        })();
        if let Err(error) = result {
            let _ = writeln!(writer, "[supercov] could not read {phase} output: {error}");
        }
    }
    // A failed command whose output is asked to be kept (a strong pass's
    // round) leaves it where it was written, for whoever reads why.
    if !(failed && keep_failed) {
        let _ = fs::remove_file(path);
    }
}

fn validate(plan: &ExecutionPlan) -> Result<(), OrchestrationError> {
    if plan.test.kind != PhaseKind::Test {
        return Err(OrchestrationError::InvalidPlan(
            "the terminal command must be a test phase".into(),
        ));
    }
    if plan.test.name.trim().is_empty() {
        return Err(OrchestrationError::InvalidPlan(
            "phase names must not be empty".into(),
        ));
    }
    for phase in &plan.preparation {
        if phase.kind == PhaseKind::Test {
            return Err(OrchestrationError::InvalidPlan(
                "a test phase cannot appear before the terminal test command".into(),
            ));
        }
        if phase.name.trim().is_empty() {
            return Err(OrchestrationError::InvalidPlan(
                "phase names must not be empty".into(),
            ));
        }
    }
    Ok(())
}

pub fn execute_plan(
    plan: &ExecutionPlan,
    options: SupervisionOptions,
    writer: &mut dyn Write,
    before_phase: impl FnMut(&ExecutionPhase, &mut dyn Write) -> Result<(), OrchestrationError>,
) -> Result<ExecutionResult, OrchestrationError> {
    let supervisor = ProcessSupervisor::new()?;
    execute_plan_with_supervisor(&supervisor, plan, options, writer, before_phase)
}

/// The same, the first command's process started already where `early` has it.
pub(crate) fn execute_plan_started(
    plan: &ExecutionPlan,
    early: Option<crate::early_start::Beside>,
    options: SupervisionOptions,
    writer: &mut dyn Write,
) -> Result<ExecutionResult, OrchestrationError> {
    let supervisor = ProcessSupervisor::new()?;
    let early = early.and_then(crate::early_start::Beside::started);
    let supervisor = supervisor.with_early(early);
    execute_plan_with_supervisor(&supervisor, plan, options, writer, |_, _| Ok(()))
}

pub fn execute_plan_with_supervisor(
    supervisor: &ProcessSupervisor,
    plan: &ExecutionPlan,
    options: SupervisionOptions,
    writer: &mut dyn Write,
    mut before_phase: impl FnMut(&ExecutionPhase, &mut dyn Write) -> Result<(), OrchestrationError>,
) -> Result<ExecutionResult, OrchestrationError> {
    validate(plan)?;
    let verbose = crate::process_supervision::verbose_output(|name| std::env::var(name).ok());
    // One guard spans every external phase. Signals received after a build
    // exits but before the test spawns remain pending and prevent that spawn.
    let mut executions = Vec::new();
    for phase in plan.preparation.iter().chain(std::iter::once(&plan.test)) {
        before_phase(phase, writer)?;
        let started = Instant::now();
        let result = match supervisor.supervise(&phase.command, options, writer) {
            Ok(result) => result,
            Err(error) => {
                if let Some(path) = &phase.command.captured_output {
                    publish_captured_output(
                        path,
                        &phase.name,
                        true,
                        verbose,
                        phase.command.keep_failed_output,
                        writer,
                    );
                }
                return Err(error.into());
            }
        };
        let exit_code = result.exit_code();
        if let Some(path) = &phase.command.captured_output {
            publish_captured_output(
                path,
                &phase.name,
                exit_code != 0,
                verbose,
                phase.command.keep_failed_output,
                writer,
            );
        }
        let interrupted_signal = result.interrupted_signal;
        executions.push(PhaseExecution {
            name: phase.name.clone(),
            kind: phase.kind,
            duration_ms: duration_milliseconds(started),
            result,
        });
        if exit_code != 0 {
            return Ok(ExecutionResult {
                phases: executions,
                exit_code,
                interrupted_signal,
            });
        }
    }
    Ok(ExecutionResult {
        phases: executions,
        exit_code: 0,
        interrupted_signal: None,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;

    fn temporary() -> PathBuf {
        // The clock ticks once per microsecond, so four tests that start
        // together were drawing the same directory: one test read another's
        // `successful.log` and another's command exited nonzero because its
        // script had just been deleted by a neighbour's cleanup. The counter is
        // what makes each name its own, and `create_dir` -- not
        // `create_dir_all` -- means a repeat is a failure here rather than a
        // mystery somewhere else.
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "supercov-orchestration-{}-{nonce}-{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    fn shell(root: &Path, name: &str, script: &str) -> ExecutionPhase {
        ExecutionPhase {
            name: name.into(),
            kind: if name == "test" {
                PhaseKind::Test
            } else {
                PhaseKind::Build
            },
            command: CommandSpec {
                program: OsString::from("/bin/sh"),
                arguments: vec![OsString::from("-c"), OsString::from(script)],
                cwd: root.into(),
                environment: None,
                captured_output: None,
                keep_failed_output: false,
                console: None,
            },
        }
    }

    #[cfg(unix)]
    #[test]
    fn executes_build_then_test_and_reports_each_result() {
        let root = temporary();
        let order = root.join("order");
        let plan = ExecutionPlan {
            preparation: vec![shell(&root, "build", "printf build > order")],
            test: shell(&root, "test", "printf -- '-test' >> order"),
        };
        let mut seen = Vec::new();
        let result = execute_plan(
            &plan,
            SupervisionOptions::default(),
            &mut Vec::new(),
            |phase, _| {
                seen.push(phase.kind);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(seen, [PhaseKind::Build, PhaseKind::Test]);
        assert_eq!(fs::read_to_string(order).unwrap(), "build-test");
        assert_eq!(result.phases.len(), 2);
        // A plan run where the user's signals cannot be forwarded runs
        // nothing.
        let refused = crate::fault::during("signal-install", || {
            execute_plan(
                &plan,
                SupervisionOptions::default(),
                &mut Vec::new(),
                |_, _| Ok(()),
            )
        });
        assert!(refused.is_err());
        let refused = crate::fault::during("signal-install", || {
            execute_plan_started(&plan, None, SupervisionOptions::default(), &mut Vec::new())
        });
        assert!(refused.is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_build_never_starts_the_test() {
        let root = temporary();
        let plan = ExecutionPlan {
            preparation: vec![shell(&root, "build", "exit 7")],
            test: shell(&root, "test", "touch incorrectly-started"),
        };
        let result = execute_plan(
            &plan,
            SupervisionOptions::default(),
            &mut Vec::new(),
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(result.exit_code, 7);
        assert_eq!(result.phases.len(), 1);
        assert!(!root.join("incorrectly-started").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_an_ambiguous_or_nonterminal_test_plan_before_spawning() {
        let root = temporary();
        let mut invalid_test = shell(&root, "test", "touch incorrectly-started");
        invalid_test.kind = PhaseKind::Build;
        let plan = ExecutionPlan {
            preparation: Vec::new(),
            test: invalid_test,
        };
        let result = execute_plan(
            &plan,
            SupervisionOptions::default(),
            &mut Vec::new(),
            |_, _| Ok(()),
        );
        assert!(matches!(result, Err(OrchestrationError::InvalidPlan(_))));
        assert!(!root.join("incorrectly-started").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn successful_preparation_is_quiet_but_failed_output_is_retained() {
        let root = temporary();
        let successful_log = root.join("successful.log");
        let mut successful = shell(&root, "build", "printf noisy-success");
        successful.command.captured_output = Some(successful_log.clone());
        let mut writer = Vec::new();
        let result = execute_plan(
            &ExecutionPlan {
                preparation: vec![successful],
                test: shell(&root, "test", "exit 0"),
            },
            SupervisionOptions::default(),
            &mut writer,
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(writer.is_empty());
        assert!(!successful_log.exists());

        let failed_log = root.join("failed.log");
        let mut failed = shell(&root, "build", "printf useful-failure; exit 7");
        failed.command.captured_output = Some(failed_log.clone());
        let result = execute_plan(
            &ExecutionPlan {
                preparation: vec![failed],
                test: shell(&root, "test", "exit 0"),
            },
            SupervisionOptions::default(),
            &mut writer,
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(result.exit_code, 7);
        assert!(
            String::from_utf8(writer)
                .unwrap()
                .contains("useful-failure")
        );
        assert!(!failed_log.exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// A plan whose test or preparation phase has no name, or that prepares
    /// with a test phase, is refused before anything runs.
    #[test]
    fn a_plan_with_an_unnamed_phase_or_an_early_test_is_refused() {
        let root = temporary();
        let refusal = |plan: &ExecutionPlan| match execute_plan(
            plan,
            SupervisionOptions::default(),
            &mut Vec::new(),
            |_, _| Ok(()),
        ) {
            Err(OrchestrationError::InvalidPlan(reason)) => reason,
            other => panic!("{other:?}"),
        };
        let mut unnamed = shell(&root, "test", "touch incorrectly-started");
        unnamed.name = " ".into();
        assert_eq!(
            refusal(&ExecutionPlan {
                preparation: Vec::new(),
                test: unnamed.clone(),
            }),
            "phase names must not be empty"
        );
        let mut early = shell(&root, "build", "touch incorrectly-started");
        early.kind = PhaseKind::Test;
        assert_eq!(
            refusal(&ExecutionPlan {
                preparation: vec![early],
                test: shell(&root, "test", "touch incorrectly-started"),
            }),
            "a test phase cannot appear before the terminal test command"
        );
        unnamed.kind = PhaseKind::Build;
        assert_eq!(
            refusal(&ExecutionPlan {
                preparation: vec![unnamed],
                test: shell(&root, "test", "touch incorrectly-started"),
            }),
            "phase names must not be empty"
        );
        assert!(!root.join("incorrectly-started").exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// A failed phase's output past a mebibyte is cut to its end and says
    /// so; output that cannot be read says that instead.
    #[test]
    fn failed_output_is_cut_to_its_end_or_said_to_be_unreadable() {
        let root = temporary();
        let log = root.join("build.log");
        let mut output = vec![b'a'; CAPTURED_OUTPUT_LIMIT as usize];
        output.extend_from_slice(b"the end");
        fs::write(&log, &output).unwrap();
        let mut writer = Vec::new();
        publish_captured_output(&log, "build", true, false, false, &mut writer);
        let text = String::from_utf8(writer).unwrap();
        assert!(
            text.starts_with("[supercov] build output truncated to the final 1048576 bytes\n"),
            "{}",
            &text[..80]
        );
        assert!(text.ends_with("the end"));
        assert_eq!(text.len(), 61 + CAPTURED_OUTPUT_LIMIT as usize);
        assert!(!log.exists());
        let mut writer = Vec::new();
        publish_captured_output(
            &root.join("missing.log"),
            "build",
            true,
            false,
            false,
            &mut writer,
        );
        assert!(
            String::from_utf8(writer)
                .unwrap()
                .starts_with("[supercov] could not read build output: ")
        );
        // A writer that takes nothing, of a long output and a short one,
        // loses the output and still removes the log.
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        for contents in [&output[..], b"short"] {
            fs::write(&log, contents).unwrap();
            publish_captured_output(&log, "build", true, false, false, &mut Closed);
            assert!(!log.exists());
        }
        // Its size, the seek to its end, or the read that cannot be made says
        // the output could not be read.
        for fault in ["fs.file_metadata", "fs.seek", "fs.read_to_end_from"] {
            fs::write(&log, &output).unwrap();
            let mut writer = Vec::new();
            crate::fault::during(fault, || {
                publish_captured_output(&log, "build", true, false, false, &mut writer);
            });
            assert!(
                String::from_utf8_lossy(&writer).contains("could not read build output"),
                "{fault}"
            );
            assert!(!log.exists(), "{fault}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A phase that passed shows its output only when asked to, and either
    /// way its log is removed.
    #[test]
    fn passing_output_is_shown_only_when_verbose_output_is_asked_for() {
        let root = temporary();
        let log = root.join("build.log");
        for verbose in [false, true] {
            fs::write(&log, "built").unwrap();
            let mut writer = Vec::new();
            publish_captured_output(&log, "build", false, verbose, false, &mut writer);
            assert_eq!(writer, if verbose { &b"built"[..] } else { b"" });
            assert!(!log.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A failed command whose output is asked to be kept (a strong pass's
    /// round) shows it and leaves it where it was written; one that passed
    /// is removed all the same.
    #[test]
    fn a_failed_output_asked_to_be_kept_is_shown_and_kept() {
        let root = temporary();
        let log = root.join("round.log");
        fs::write(&log, "Process from config.webServer was not able to start").unwrap();
        let mut writer = Vec::new();
        publish_captured_output(&log, "test", true, false, true, &mut writer);
        assert_eq!(
            writer,
            b"Process from config.webServer was not able to start"
        );
        assert!(log.exists());
        let mut writer = Vec::new();
        publish_captured_output(&log, "test", false, false, true, &mut writer);
        assert!(writer.is_empty());
        assert!(!log.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn verbose_output_is_asked_for_by_either_variable() {
        let environment = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        };
        use crate::process_supervision::verbose_output;
        assert!(!verbose_output(environment(&[])));
        assert!(verbose_output(environment(&[("SUPERCOV_VERBOSE", "yes")])));
        assert!(verbose_output(environment(&[("SUPERCOV_DEBUG", "1")])));
        assert!(!verbose_output(environment(&[("SUPERCOV_DEBUG", "0")])));
        // The first variable set is the one that answers.
        assert!(!verbose_output(environment(&[
            ("SUPERCOV_VERBOSE", "no"),
            ("SUPERCOV_DEBUG", "true"),
        ])));
    }

    /// A phase that cannot start fails the plan, and its captured output
    /// is published as a failure's would be.
    #[cfg(unix)]
    #[test]
    fn a_phase_that_cannot_start_fails_the_plan() {
        let root = temporary();
        let log = root.join("test.log");
        let mut test = shell(&root, "test", "exit 0");
        test.command.program = OsString::from(root.join("no-such-program"));
        test.command.captured_output = Some(log.clone());
        fs::write(&log, "partial").unwrap();
        let mut writer = Vec::new();
        let result = execute_plan(
            &ExecutionPlan {
                preparation: Vec::new(),
                test,
            },
            SupervisionOptions::default(),
            &mut writer,
            |_, _| Ok(()),
        );
        assert!(result.is_err());
        assert_eq!(String::from_utf8(writer).unwrap(), "partial");
        assert!(!log.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn each_orchestration_error_says_what_failed() {
        use super::OrchestrationError as E;
        let messages = [
            E::InvalidPlan("cycle".into()),
            E::PhaseSetup {
                phase: "server".into(),
                reason: "port".into(),
            },
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "invalid execution plan: cycle",
                "could not prepare server phase: port",
            ]
        );
    }
}
