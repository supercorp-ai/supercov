//! A process that runs a C# project's tests with one mutant after another
//! (`runtime/csharp/worker/Worker.cs`): how it is started, asked and ended.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use crate::child_signal_guard::{RegisteredChild, kill_tree, process_group, register_group};
use crate::fault_fs as fs;
use crate::fault_process::Launch as _;

/// The program, beside the tests it runs.
pub(crate) const WORKER: &str = "supercov-worker.dll";

/// How a project's tests are run: the same for each process of it.
#[derive(Debug)]
pub(crate) struct Tests {
    pub(crate) dotnet: PathBuf,
    /// The tests' own directory, with their libraries.
    pub(crate) directory: PathBuf,
    /// The tests' assembly, and those with mutants.
    pub(crate) assembly: String,
    pub(crate) own: Vec<String>,
    pub(crate) environment: Vec<(OsString, OsString)>,
    /// Where each process has what its tests print.
    pub(crate) logs: PathBuf,
}

/// What a process answers: each kind of answer has some of these.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Answer {
    /// Whether the tests can be set up more than once in one process.
    pub(crate) twice: bool,
    /// How many tests ran.
    pub(crate) ran: u64,
    /// The test that failed, its class and method, and why it did.
    pub(crate) killer: Option<String>,
    pub(crate) method: Option<String>,
    pub(crate) why: Option<String>,
    /// A loop was stopped that turned far more often than without the mutant.
    pub(crate) spent: bool,
    /// What went wrong outside the tests.
    pub(crate) error: Option<String>,
    /// `no` where the test fails without the mutant too.
    pub(crate) sure: String,
    /// The tests that fail then.
    pub(crate) failing: Vec<String>,
    /// The mutant has to be tried in a process of its own.
    pub(crate) undecided: bool,
    /// Bytes the process has, and seconds of processor time it took so far.
    pub(crate) memory: u64,
    pub(crate) processor: f64,
    /// The test that did not end in its time: the process has ended itself.
    hangs: Option<String>,
}

/// What came of asking.
#[derive(Debug)]
pub(crate) enum Said {
    Answer(Box<Answer>),
    /// This test, or something outside the tests, did not end in time.
    Hangs(Option<String>),
    /// The process ended, with these last words.
    Ended(String),
    /// The pass is over.
    Stopped,
}

/// One such process.
pub(crate) struct Worker {
    child: Child,
    input: ChildStdin,
    lines: Receiver<String>,
    log: PathBuf,
    _registered: RegisteredChild,
}

/// How often a process that works is looked after.
const LOOK: Duration = Duration::from_millis(100);

impl Worker {
    pub(crate) fn start(tests: &Tests, number: usize) -> Result<Self, String> {
        let log = tests.logs.join(format!("tests-{number}.log"));
        let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
        // fault-site: csharp-worker.start.log
        let said = fs::open_with(std::fs::OpenOptions::new().create(true).write(true), &log)
            .map_err(|error| failed(&log, error))?;
        let beside = |ending: &str| {
            let name = format!("{}{ending}", tests.assembly);
            tests.directory.join(name)
        };
        let mut command = Command::new(&tests.dotnet);
        command.arg("exec");
        let dependencies = beside(".deps.json");
        if dependencies.is_file() {
            command.arg("--depsfile").arg(dependencies);
        }
        command
            .arg("--runtimeconfig")
            .arg(beside(".runtimeconfig.json"))
            .arg(tests.directory.join(WORKER))
            .arg(beside(".dll"))
            .args(&tests.own)
            .current_dir(&tests.directory)
            .env_clear()
            .envs(tests.environment.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(said);
        // What its tests start ends with it.
        process_group(&mut command);
        // fault-site: csharp-worker.start
        let started = command.launch();
        let mut child = started.map_err(|error| failed(&tests.dotnet, error))?;
        let registered = register_group(&child);
        let input = child.stdin.take().expect("piped above");
        let output = child.stdout.take().expect("piped above");
        let (send, lines) = channel();
        crate::threads::background(move || {
            let lines = BufReader::new(output).lines().map_while(Result::ok);
            // Nobody listens any more once the process is given up.
            let _ = lines.map(|line| send.send(line)).find(Result::is_err);
        });
        Ok(Self {
            child,
            input,
            lines,
            log,
            _registered: registered,
        })
    }

    /// The process to check while the tests are running.
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Has it do `work`, for `limit` at most, unless `stopped` says that the
    /// pass is over.
    pub(crate) fn ask(
        &mut self,
        work: &Value,
        limit: Duration,
        stopped: &dyn Fn() -> bool,
    ) -> Said {
        // One that has ended says so below.
        let _ = self
            .input
            .write_all(format!("{work}\n").as_bytes())
            .and_then(|()| self.input.flush());
        let started = Instant::now();
        loop {
            match self.lines.recv_timeout(LOOK) {
                Ok(line) => {
                    let answer = serde_json::from_str::<Answer>(&line).unwrap_or_default();
                    return match answer.hangs {
                        Some(test) => Said::Hangs(Some(test).filter(|test| !test.is_empty())),
                        None => Said::Answer(Box::new(answer)),
                    };
                }
                Err(RecvTimeoutError::Disconnected) => return Said::Ended(self.last_words()),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if stopped() {
                return Said::Stopped;
            }
            if started.elapsed() > limit {
                return Said::Hangs(None);
            }
        }
    }

    /// The first of what it said before it ended: .NET says what was thrown,
    /// and then where, at length.
    fn last_words(&self) -> String {
        let said = fs::read(&self.log).unwrap_or_default();
        let said = String::from_utf8_lossy(&said);
        let lines = said.lines().map(str::trim);
        let lines = lines.filter(|line| !line.is_empty()).take(4);
        lines.collect::<Vec<_>>().join(" ")
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        kill_tree(&mut self.child);
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.log);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;

    /// Asks a process that does as `script` says, in a shell: what it said.
    fn asked(script: &str, limit: Duration, stopped: bool) -> Said {
        let made = tempfile::tempdir().unwrap();
        let dotnet = made.path().join("dotnet");
        std::fs::write(&dotnet, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&dotnet, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tests = Tests {
            dotnet,
            directory: made.path().to_owned(),
            assembly: "Checks".into(),
            own: vec!["Shop".into()],
            environment: vec![("PATH".into(), "/bin:/usr/bin".into())],
            logs: made.path().to_owned(),
        };
        let mut worker = Worker::start(&tests, 7).unwrap();
        let said = worker.ask(&json!({ "do": "run" }), limit, &|| stopped);
        assert!(made.path().join("tests-7.log").is_file());
        drop(worker);
        assert!(!made.path().join("tests-7.log").exists());
        said
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn a_process_says_what_came_of_a_mutant() {
        let answers = r#"read asked; case "$asked $*" in *run*exec*--runtimeconfig*Checks.dll" Shop") echo '{"ran":3,"killer":"Tests.One","sure":"yes"}';; esac; sleep 60"#;
        let Said::Answer(answer) = asked(answers, LONG, false) else {
            panic!("no answer");
        };
        assert_eq!((answer.ran, answer.sure.as_str()), (3, "yes"));
        assert_eq!(answer.killer.as_deref(), Some("Tests.One"));
    }

    #[test]
    fn a_process_that_says_nothing_hangs_ended_or_is_stopped() {
        for (script, limit, stopped, expected) in [
            // The test it was running, or what runs outside them.
            (
                r#"echo '{"hangs":"Tests.One"}'; sleep 60"#,
                LONG,
                false,
                "Hangs(Some(\"Tests.One\"))",
            ),
            (
                r#"echo '{"hangs":""}'; sleep 60"#,
                LONG,
                false,
                "Hangs(None)",
            ),
            ("sleep 60", Duration::from_millis(150), false, "Hangs(None)"),
            ("sleep 60", LONG, true, "Stopped"),
            // Its first words, not where they were said from.
            (
                "printf 'Thrown: no\\n\\n   at A\\n at B\\n at C\\n at D\\n' >&2",
                LONG,
                false,
                "Ended(\"Thrown: no at A at B at C\")",
            ),
        ] {
            let said = asked(script, limit, stopped);
            assert_eq!(format!("{said:?}"), expected, "{script}");
        }
    }
}
