//! Runs a program with a mutant on for as long as it may, and ends it with all
//! it started.
//!
//! A mutant may loop, ask for all the memory there is, or crash. The processor
//! time a run takes is the system's to limit, and the time it waits is watched
//! here.

use std::collections::HashMap;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::fault_process::Launch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    Passed,
    /// As the system says it: `exit status: 1`.
    Failed(String),
    TimedOut,
}

/// Whether what the child said at its end is that it passed.
fn failed_or_passed(status: std::io::Result<std::process::ExitStatus>) -> Ended {
    match status {
        Ok(status) if status.success() => Ended::Passed,
        other => {
            Ended::Failed(other.map_or_else(|error| error.to_string(), |status| status.to_string()))
        }
    }
}

/// The memory a program may have at first.
#[cfg(any(target_os = "linux", windows))]
const MEMORY: u64 = 4 << 30;

/// Stops what runs too long. A process that waits takes no processor time.
#[derive(Default)]
pub(crate) struct Watch(Mutex<HashMap<u32, (Instant, Tree)>>);

/// What a run may take.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) processor: Duration,
    /// In all, waiting included.
    pub(crate) wall: Duration,
    /// Whether its memory has a limit too.
    pub(crate) memory: bool,
}

impl Limits {
    pub(crate) fn of(processor: Duration, memory: bool) -> Self {
        Self {
            processor,
            wall: (processor * 2).max(Duration::from_secs(2)),
            memory,
        }
    }
}

/// What a call to the system that says 0 when it worked came to.
#[cfg(unix)]
fn answered(answer: libc::c_int) -> std::io::Result<()> {
    match answer {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Calls it again for as long as a signal ends it.
#[cfg(unix)]
fn until_done(mut call: impl FnMut() -> std::io::Result<()>) {
    while call().is_err_and(|error| error.kind() == std::io::ErrorKind::Interrupted) {}
}

impl Watch {
    pub(crate) fn patrol(&self, over: &AtomicBool) {
        while !over.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            let now = Instant::now();
            let running = self.0.lock().expect("what runs");
            for (_, tree) in running.values().filter(|(limit, _)| *limit < now) {
                tree.stop();
            }
        }
    }
}

/// A process and everything it started: the group it leads.
#[cfg(unix)]
struct Tree(i32);

#[cfg(unix)]
impl Tree {
    fn stop(&self) {
        // SAFETY: the group is the process's own, made for it when it began,
        // and the process is not waited for before it is out of the watch.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[cfg(unix)]
impl Watch {
    /// Runs `command` within its limits.
    pub(crate) fn run(&self, mut command: Command, limits: Limits) -> Ended {
        let Limits {
            processor,
            wall,
            memory: limited,
        } = limits;
        use std::os::unix::process::{CommandExt, ExitStatusExt};

        let timer = libc::itimerval {
            it_interval: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            it_value: libc::timeval {
                tv_sec: processor.as_secs() as _,
                tv_usec: processor.subsec_micros() as _,
            },
        };
        // SAFETY: `setitimer` and `setrlimit` only change the new process,
        // and allocate nothing.
        unsafe {
            command.pre_exec(move || {
                #[cfg(target_os = "linux")]
                if limited {
                    let memory = libc::rlimit {
                        rlim_cur: MEMORY,
                        rlim_max: MEMORY,
                    };
                    libc::setrlimit(libc::RLIMIT_AS, &memory);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = limited;
                // Where Linux hands what a crash leaves to a program, only a
                // limit of one byte keeps it from doing so.
                let least = cfg!(target_os = "linux").into();
                let none = libc::rlimit {
                    rlim_cur: least,
                    rlim_max: least,
                };
                libc::setrlimit(libc::RLIMIT_CORE, &none);
                libc::setitimer(libc::ITIMER_PROF, &timer, std::ptr::null_mut());
                Ok(())
            });
        }
        command.process_group(0);
        // fault-site: cpp-limits.run
        let mut child = match command.launch() {
            Ok(child) => child,
            Err(error) => return Ended::Failed(error.to_string()),
        };
        let leader = child.id().cast_signed();
        let registered = crate::child_signal_guard::register_group(&child);
        let running = || self.0.lock().expect("what runs");
        running().insert(child.id(), (Instant::now() + wall, Tree(leader)));
        // SAFETY: waits for this process without reaping it, so that its
        // number, and its group's, stay its own until what it left is ended.
        unsafe {
            let mut about: libc::siginfo_t = std::mem::zeroed();
            until_done(|| {
                let options = libc::WEXITED | libc::WNOWAIT;
                answered(libc::waitid(libc::P_PID, child.id(), &mut about, options))
            });
        }
        running().remove(&child.id());
        Tree(leader).stop();
        drop(registered);
        match child.wait() {
            Ok(status) if matches!(status.signal(), Some(libc::SIGPROF | libc::SIGKILL)) => {
                Ended::TimedOut
            }
            status => failed_or_passed(status),
        }
    }
}

/// A process and everything it started: the job it is in.
#[cfg(windows)]
struct Tree(std::sync::Arc<crate::process_supervision::JobHandle>);

#[cfg(windows)]
impl Tree {
    fn stop(&self) {
        self.0.end(crate::process_supervision::JOB_ENDED);
    }
}

/// What Windows ends a process with that took more processor time than its job
/// may, by its own name for it and by the kernel's where the process had only
/// begun, and what [`Tree::stop`] does.
#[cfg(windows)]
const OVER: [i32; 3] = [
    1816,
    0xc000_0044_u32.cast_signed(),
    crate::process_supervision::JOB_ENDED,
];

#[cfg(windows)]
impl Watch {
    /// Runs `command` within its limits.
    pub(crate) fn run(&self, mut command: Command, limits: Limits) -> Ended {
        let Limits {
            processor,
            wall,
            memory: limited,
        } = limits;
        let memory = limited.then_some(MEMORY);
        let job = match crate::process_supervision::JobHandle::limited(processor, memory) {
            Ok(job) => std::sync::Arc::new(job),
            Err(error) => return Ended::Failed(error.to_string()),
        };
        // fault-site: cpp-limits.run-in-a-job
        let mut child = match command.launch() {
            Ok(child) => child,
            Err(error) => return Ended::Failed(error.to_string()),
        };
        if job.assign(&child).is_err() {
            // One that has ended already is in no job.
            return failed_or_passed(child.wait());
        }
        let running = || self.0.lock().expect("what runs");
        let watched = (Instant::now() + wall, Tree(job.clone()));
        running().insert(child.id(), watched);
        let status = child.wait();
        running().remove(&child.id());
        job.terminate();
        match status {
            Ok(status) if status.code().is_some_and(|code| OVER.contains(&code)) => Ended::TimedOut,
            status => failed_or_passed(status),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_program_ends_or_is_ended() {
        let watch = Watch::default();
        watch.patrol(&AtomicBool::new(true));
        let limits = |wall| Limits {
            wall: Duration::from_millis(wall),
            ..Limits::of(Duration::from_secs(20), true)
        };
        let of = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let over = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let patrol = crate::threads::spawn_scoped(scope, || watch.patrol(&over));
            assert_eq!(watch.run(of("exit 0"), limits(20_000)), Ended::Passed);
            let failed = watch.run(of("exit 3"), limits(20_000));
            assert_eq!(failed, Ended::Failed("exit status: 3".into()));
            assert_eq!(watch.run(of("sleep 20"), limits(100)), Ended::TimedOut);
            over.store(true, Ordering::Relaxed);
            drop(patrol);
        });
        let none = watch.run(Command::new("/no/such/program"), limits(100));
        assert!(matches!(none, Ended::Failed(_)));
        let error = Err(std::io::Error::other("gone"));
        assert_eq!(failed_or_passed(error), Ended::Failed("gone".into()));
        assert!(answered(0).is_ok() && answered(-1).is_err());
        let mut left = 2;
        until_done(|| {
            left -= 1;
            match left {
                0 => Ok(()),
                _ => Err(std::io::ErrorKind::Interrupted.into()),
            }
        });
        assert_eq!(left, 0);
        until_done(|| Err(std::io::Error::other("no such child")));
    }
}
