//! Ends what a mutation run started, where Supercov itself was ended first.
//!
//! A mutant can make a test run forever, and Supercov ends such a test once
//! it is late. Nothing did where Supercov was killed before, or ended itself
//! at its budget: on 2026-12-27 fifteen test programs of Swift's, each in a
//! process group of its own, went on for a day at a full core each.
//!
//! So a small process of its own waits for Supercov to end. Every process of
//! the run has the run's variable in its environment, in whatever group it is
//! and whoever started it, and only those that have it are ended.
//!
//! Windows needs none of it: a Job Object ends its processes with Supercov.

use std::path::Path;

/// What the process that waits is started with.
pub const COMMAND: &str = "__watch-marked";

#[cfg(unix)]
mod unix {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::io::{BufRead, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    use crate::fault_process::Launch as _;
    use crate::process_supervision::{MARKER, processes_with, supervision_marker, value_in};

    /// How long what is left has to end by itself once it is told to.
    const GRACE: Duration = Duration::from_secs(2);
    /// How long after that it is looked for.
    const PATIENCE: Duration = Duration::from_secs(10);
    const LOOK: Duration = Duration::from_millis(100);
    const DONE: &str = "done";
    /// What says, to a process that judges one mutant, which that is.
    const MUTANTS: [&str; 3] = [
        crate::strong_driver::ACTIVE_MUTANT,
        crate::swift_tools::MUTANT_VARIABLE,
        crate::dart_strong::MUTANT_VARIABLE,
    ];

    struct Waiting {
        marker: String,
        input: ChildStdin,
    }

    static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

    fn waiting() -> MutexGuard<'static, Option<Waiting>> {
        WAITING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// While this is there, what Supercov starts does not outlive it.
    pub struct Watch(Child);

    /// `None` where the process cannot be started: the run goes on as it is.
    pub fn watch(program: &super::Path) -> Option<Watch> {
        let mut command = Command::new(program);
        command
            .arg(super::COMMAND)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Ctrl-C, and what ends Supercov's group, do not reach it.
        crate::child_signal_guard::process_group(&mut command);
        let mut child = command.launch().ok()?;
        let input = child.stdin.take()?;
        let marker = supervision_marker();
        *waiting() = Some(Waiting {
            marker: marker.clone(),
            input,
        });
        tell(&marker);
        Some(Watch(child))
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            tell(DONE);
            *waiting() = None;
            let _ = self.0.wait();
        }
    }

    /// Processes with the variable `marker` are the run's as well.
    pub(crate) fn tell(marker: &str) {
        if let Some(waiting) = waiting().as_mut() {
            let _ = waiting.input.write_all(format!("{marker}\n").as_bytes());
        }
    }

    /// Gives `command` the run's variable, unless it has one that was told.
    pub(crate) fn mark(command: &mut Command) {
        if let Some(waiting) = waiting().as_ref() {
            let mut names = command.get_envs().map(|(name, _)| name);
            if !names.any(|name| name.as_encoded_bytes().starts_with(MARKER.as_bytes())) {
                command.env(&waiting.marker, "1");
            }
        }
    }

    /// Waits for Supercov to end, and ends what it left. Where the run was
    /// done, that is only what was started with a mutant on: a build server
    /// that a command started is there for the next one.
    pub fn wait(told: impl BufRead) {
        let markers = told.lines().map_while(Result::ok).collect::<Vec<_>>();
        let is_done = markers.last().is_some_and(|last| last == DONE);
        end(|environment| {
            let has = |name: &str| value_in(environment, name).is_some();
            markers.iter().any(|marker| has(marker))
                && (!is_done || MUTANTS.map(has).contains(&true))
        });
    }

    /// Ends the processes whose environment is `theirs`.
    pub(crate) fn end(theirs: impl Fn(&[OsString]) -> bool) {
        let since = Instant::now();
        let mut asked = BTreeSet::new();
        while since.elapsed() < GRACE + PATIENCE {
            let left = processes_with(&theirs);
            if left.is_empty() {
                return;
            }
            for (pid, _) in left {
                let late = since.elapsed() >= GRACE;
                if late || asked.insert(pid) {
                    let signal = if late { libc::SIGKILL } else { libc::SIGTERM };
                    // SAFETY: `kill` takes no pointer. The process had the
                    // run's variable a moment ago; one gone since is no error.
                    let _ = unsafe { libc::kill(pid, signal) };
                }
            }
            std::thread::sleep(LOOK);
        }
    }
}

#[cfg(unix)]
pub use unix::{Watch, wait, watch};
#[cfg(unix)]
pub(crate) use unix::{end, mark, tell};

#[cfg(not(unix))]
pub struct Watch;

#[cfg(not(unix))]
pub fn watch(_program: &Path) -> Option<Watch> {
    None
}

#[cfg(not(unix))]
pub fn wait(_told: impl std::io::BufRead) {}

#[cfg(not(unix))]
pub(crate) fn mark(_command: &mut std::process::Command) {}
