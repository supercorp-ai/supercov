//! Take the test processes down with the runner.
//!
//! The owned Rust runner starts every libtest case in a process of its own and
//! waits for it. A signal that reaches the runner alone -- a supervisor's
//! SIGTERM, a `kill <pid>` from a script -- ended the runner and left the test
//! process running: on 2026-09-07 an orphaned tokio `test_tuning` spun on two
//! cores for an hour and starved every run that followed. Ctrl-C in a terminal
//! never showed this, because the shell signals the whole foreground process
//! group and the child dies with its parent.
//!
//! While a guard is installed, SIGHUP, SIGINT and SIGTERM first send SIGTERM
//! to every registered child. During libtest the first signal is deferred
//! through publication. Otherwise it takes its default action immediately, so
//! the runner exits exactly as it did before. The handler touches nothing but
//! a fixed table of atomics and `kill(2)`, both of which are safe inside a
//! signal handler.
//!
//! Windows delivers no signal a process can catch, but the kernel closes
//! every handle a dying process held: while a guard is installed, each
//! registered child is placed in a Job Object that kills its members when its
//! handle closes, so the test processes die with the runner however it ends.

use crate::fault_process::{Launch, Reap};
use std::io;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

/// Make a wait of up to 5 ms between checks on one test process. Many tests
/// end sooner. On Linux wake as soon as the process exits, even if a child
/// still has its pipes open. Only the caller's `try_wait` decides the status.
#[cfg(target_os = "linux")]
pub(crate) fn exit_wait(child: &Child) -> impl Fn() + use<> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    // An older kernel or a sandbox can deny pidfd_open. Polling no file
    // descriptors then waits the same interval as on other systems.
    let exit = pidfd_open(Pid::from_child(child), PidfdFlags::empty()).ok();
    move || {
        let mut descriptor = exit.as_ref().map(|fd| PollFd::new(fd, PollFlags::IN));
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        };
        let _ = poll(descriptor.as_mut_slice(), Some(&wait));
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn exit_wait(_child: &Child) -> impl Fn() + use<> {
    || std::thread::sleep(Duration::from_millis(5))
}

/// How many children can be registered at once. The runner runs at most one
/// child per worker thread, and machines with more cores than this are rare;
/// a child that finds no free slot is simply not tracked.
const SLOTS: usize = 512;
/// An empty slot, copied into each: written as a constant, not a `const`
/// block, so no code here is left for the compiler to run unmeasured.
#[allow(clippy::declare_interior_mutable_const)]
const FREE: AtomicU32 = AtomicU32::new(0);
static CHILDREN: [AtomicU32; SLOTS] = [FREE; SLOTS];
/// The bit a slot's pid carries when its child leads a process group of its
/// own, which the signal goes to whole: a pid is a positive `pid_t`, so the
/// bit is never a pid's.
const GROUP: u32 = 1 << 31;
static GUARDS: AtomicUsize = AtomicUsize::new(0);

/// Send `signal` to every registered child. Safe to call from a signal
/// handler: it only loads atomics and calls `kill(2)`.
pub fn signal_registered_children(signal: i32) {
    CHILDREN.iter().for_each(|slot| {
        let pid = slot.load(Ordering::SeqCst);
        if pid > 0 {
            // A group's leader is signalled with its group: the negative pid.
            let target = (pid & !GROUP).cast_signed() * if pid & GROUP == 0 { 1 } else { -1 };
            #[cfg(unix)]
            // SAFETY: `kill` with a positive pid signals that process only,
            // and with a negative one the process group the child leads; a
            // Unix pid is a positive `pid_t`, whatever type it is read as.
            unsafe {
                libc::kill(target, signal);
            }
            #[cfg(not(unix))]
            let _ = target;
            #[cfg(not(unix))]
            let _ = signal;
        }
    });
}

/// Whether the run's deadline has passed: nothing more is started.
static EXPIRED: AtomicBool = AtomicBool::new(false);

/// Whether the deadline a [`Deadline`] keeps has passed.
pub fn deadline_passed() -> bool {
    EXPIRED.load(Ordering::SeqCst)
}

/// A run's `SUPERCOV_COMMAND_TIMEOUT_MS`, kept as a supervised command's is
/// (contracts/v1/process-supervision.md): past it, it asks every
/// registered child to stop, makes it stop after `grace`, and starts no
/// other. Dropping it before then ends the watch.
pub struct Deadline {
    timeout: Option<Duration>,
    cancel: Option<std::sync::mpsc::Sender<()>>,
    watch: Option<crate::threads::Thread<()>>,
}

impl Deadline {
    /// A deadline `timeout` from now, or none.
    pub fn start(timeout: Option<Duration>, grace: Duration) -> Self {
        use std::sync::mpsc::RecvTimeoutError::Timeout;
        EXPIRED.store(false, Ordering::SeqCst);
        let Some(limit) = timeout else {
            return Self {
                timeout,
                cancel: None,
                watch: None,
            };
        };
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        let watch = crate::threads::spawn(move || {
            if cancelled.recv_timeout(limit) != Err(Timeout) {
                return;
            }
            // The run says so on its own diagnostics: the caller holds
            // standard error while it runs, and a write from here would wait
            // for it forever.
            EXPIRED.store(true, Ordering::SeqCst);
            #[cfg(unix)]
            {
                signal_registered_children(libc::SIGTERM);
                // A child that ignores SIGTERM is killed; one the run
                // waited for in the meantime is gone already.
                if cancelled.recv_timeout(grace) == Err(Timeout) {
                    signal_registered_children(libc::SIGKILL);
                }
            }
            // Windows has no signal to ask with: the guard's Job Object ends
            // every child in it at once.
            #[cfg(windows)]
            {
                let _ = grace;
                windows_job::terminate();
            }
            #[cfg(not(any(unix, windows)))]
            let _ = grace;
        });
        Self {
            timeout,
            cancel: Some(cancel),
            watch: Some(watch),
        }
    }

    /// The milliseconds allowed, when the deadline has passed.
    pub fn passed(&self) -> Option<u128> {
        self.timeout
            .filter(|_| deadline_passed())
            .map(|timeout| timeout.as_millis())
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        drop(self.cancel.take());
        if let Some(watch) = self.watch.take() {
            let _ = watch.join();
        }
    }
}

/// Start `command`, unless the run's deadline has passed.
trait Start {
    fn start(&mut self) -> io::Result<Child>;
}

impl Start for Command {
    #[track_caller]
    fn start(&mut self) -> io::Result<Child> {
        if deadline_passed() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the command's deadline passed",
            ));
        }
        self.launch()
    }
}

/// A child's registration; dropping it removes the child from the table.
pub struct RegisteredChild {
    slot: Option<usize>,
}

impl Drop for RegisteredChild {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            CHILDREN[slot].store(0, Ordering::SeqCst);
        }
    }
}

/// Register a running child so a signal to the runner reaches it.
pub fn register(child: &Child) -> RegisteredChild {
    register_pid(child, child.id())
}

/// [`register`] for a child that leads a process group of its own
/// (`process_group(0)`): a signal to the runner reaches the whole group,
/// which no terminal's Ctrl-C does.
pub fn register_group(child: &Child) -> RegisteredChild {
    register_pid(child, child.id() | GROUP)
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn register_pid(child: &Child, pid: u32) -> RegisteredChild {
    #[cfg(windows)]
    windows_job::assign(child);
    RegisteredChild {
        slot: CHILDREN.iter().position(|slot| {
            slot.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        }),
    }
}

#[cfg(windows)]
mod windows_job {
    use std::process::Child;
    use std::sync::Mutex;

    use crate::process_supervision::JobHandle;

    /// One job for the guard's lifetime; children assigned to it die when the
    /// runner's handle closes, which the kernel does however the runner ends.
    static JOB: Mutex<Option<JobHandle>> = Mutex::new(None);

    fn job() -> std::sync::MutexGuard<'static, Option<JobHandle>> {
        JOB.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn create() {
        // Best effort: a runner that cannot create a job runs as it did.
        if let Ok(handle) = JobHandle::new() {
            *job() = Some(handle);
        }
    }

    pub fn release() {
        // Closing the handle kills whatever is still assigned; the runner has
        // waited for every child by the time the outermost guard drops.
        *job() = None;
    }

    /// End every child assigned to the job, the job left for any other.
    pub fn terminate() {
        if let Some(handle) = job().as_ref() {
            handle.terminate();
        }
    }

    pub fn assign(child: &Child) {
        // A child already inside a job that forbids nesting stays outside
        // ours; the runner behaves as it did before the guard existed.
        if let Some(handle) = job().as_ref() {
            let _ = handle.assign(child);
        }
    }
}

/// `Command::output()`, with the child registered while it runs: stdin
/// closed, stdout and stderr captured, exactly as `output()` does.
pub fn output(command: &mut Command) -> io::Result<Output> {
    let child = piped(command)?;
    let _registered = register(&child);
    child.wait_with_output()
}

fn piped(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // fault-site: child-signal-guard.output
        .start()
}
/// A process the pass starts leads a process group of its own.
#[cfg(unix)]
pub(crate) fn process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn process_group(_command: &mut Command) {}

/// For a process that is about to begin: one that crashes leaves nothing of
/// its memory behind, which takes longer the more it had.
#[cfg(unix)]
pub(crate) fn leave_no_core() {
    // Where Linux hands what a crash leaves to a program, only a limit of one
    // byte keeps it from doing so.
    let least = cfg!(target_os = "linux").into();
    let none = libc::rlimit {
        rlim_cur: least,
        rlim_max: least,
    };
    // SAFETY: `setrlimit` only changes this process, and allocates nothing.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) };
}

/// Ends `child`, every process of its group, and every process descended
/// from it in a group of its own (a test's `wrangler dev` and its
/// `workerd`), listed before any is ended, while they are still its.
#[cfg(unix)]
pub(crate) fn kill_tree(child: &mut std::process::Child) {
    let descendants = crate::process_supervision::descendant_process_tree(child.id());
    kill_group(child);
    // The child is among them, ended again with its group: harmless.
    descendants.iter().for_each(|process| {
        // SAFETY: kill(2) of a pid and of the group it may lead; a process
        // gone since the listing makes it fail harmlessly.
        unsafe {
            libc::kill(-(process.pid as i32), libc::SIGKILL);
            libc::kill(process.pid as i32, libc::SIGKILL);
        }
    });
}

#[cfg(not(unix))]
pub(crate) fn kill_tree(child: &mut std::process::Child) {
    kill_group(child);
}

/// Ends `child` and every process of its group.
#[cfg(unix)]
pub(crate) fn kill_group(child: &mut std::process::Child) {
    // SAFETY: kill(2) with a negative pid signals a process group: the
    // child's own, made for it at its start.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
pub(crate) fn kill_group(child: &mut std::process::Child) {
    let _ = child.kill();
}

/// Everything `source` gives until it ends or fails, each piece handed to
/// `each` as it comes. A pipe that fails part way ends what was read there.
fn read_all(mut source: impl std::io::Read, mut each: impl FnMut(&[u8])) -> Vec<u8> {
    let mut recorded = Vec::new();
    let mut chunk = [0_u8; 8192];
    while let Ok(read) = source.read(&mut chunk) {
        if read == 0 {
            break;
        }
        recorded.extend_from_slice(&chunk[..read]);
        each(&chunk[..read]);
    }
    recorded
}

/// `output`, also passing what the child writes on to this process's own
/// streams as it arrives: a test asked to run without capture shows its
/// output while it runs, and the run still reads all of it. A line of the
/// child's standard output that `keep` refuses is recorded and not shown.
pub fn output_streamed(command: &mut Command, keep: fn(&[u8]) -> bool) -> io::Result<Output> {
    test_output(command, Some(keep), None).map(|(output, _)| output)
}

// A deadline or cancellation may arrive after launch but before the
// guard can see the new group.
fn register_case(child: &mut Child) -> RegisteredChild {
    let registration = register_group(child);
    if stopping_cases() {
        kill_tree(child);
    }
    registration
}

/// A libtest case in a group of its own. The flag says whether its
/// allowance ran out, including when a descendant held the pipes open.
pub(crate) fn test_output(
    command: &mut Command,
    stream: Option<fn(&[u8]) -> bool>,
    limit: Option<Duration>,
) -> io::Result<(Output, bool)> {
    use std::io::Write;
    process_group(command);
    let mut child = piped(command)?;
    let _registered = register_case(&mut child);
    if stream.is_none() && limit.is_none() {
        return child.wait_with_output().map(|output| (output, false));
    }
    let keep = stream.unwrap_or(|_| false);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout, stderr, status, timed_out) = std::thread::scope(|scope| {
        let started = std::time::Instant::now();
        #[cfg(windows)]
        let job = limit.and_then(|_| {
            let job = crate::process_supervision::JobHandle::new().ok()?;
            job.assign(&child).ok()?;
            Some(job)
        });
        let out = crate::threads::spawn_scoped(scope, move || {
            let mut line = Vec::new();
            let recorded = read_all(stdout.expect("piped above"), |chunk| {
                if stream.is_none() {
                    return;
                }
                // A chunk is never empty: a read of nothing ends the pipe.
                chunk.iter().for_each(|byte| {
                    line.push(*byte);
                    if *byte == b'\n' {
                        if keep(&line) {
                            let _ = io::stdout().lock().write_all(&line);
                        }
                        line.clear();
                    }
                });
            });
            if keep(&line) {
                let _ = io::stdout().lock().write_all(&line);
            }
            recorded
        });
        let err = crate::threads::spawn_scoped(scope, move || {
            read_all(stderr.expect("piped above"), |chunk| {
                if stream.is_some() {
                    let _ = io::stderr().lock().write_all(chunk);
                }
            })
        });
        // Keep the leader unreaped while a descendant holds either pipe.
        // Its pid cannot be reused while it is a target for termination.
        let mut timed_out = false;
        if let Some(limit) = limit {
            loop {
                // Only Ok(None) calls for another poll. The blocking reap
                // below collects the status or propagates a wait failure.
                if out.is_finished() && err.is_finished() && !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                if started.elapsed() >= limit {
                    timed_out = true;
                    #[cfg(windows)]
                    if let Some(job) = job {
                        job.terminate();
                    }
                    kill_tree(&mut child);
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let status = child.reap()?;
        Ok::<_, io::Error>((
            out.join().unwrap_or_default(),
            err.join().unwrap_or_default(),
            status,
            timed_out,
        ))
    })?;
    Ok((
        Output {
            status,
            stdout,
            stderr,
        },
        timed_out,
    ))
}

/// `Command::status()`, with the child registered while it runs.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    // fault-site: child-signal-guard.status
    let mut child = command.start()?;
    let _registered = register(&child);
    child.wait()
}

// Zero outside the owned libtest loop, -1 while it can save partial
// results, otherwise the signal to re-deliver after releasing the run lock.
static CANCELLATION: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub(crate) fn allow_cancellation() {
    CANCELLATION.store(-1, Ordering::SeqCst);
}

pub(crate) fn cancelled() -> Option<i32> {
    let signal = CANCELLATION.load(Ordering::SeqCst);
    (signal > 0).then_some(signal)
}

// Checked both before scheduling and after registration. A stop in
// between cannot leave an unsupervised child.
pub(crate) fn stopping_cases() -> bool {
    deadline_passed() || cancelled().is_some()
}

pub(crate) fn finish_cases() {
    let _ = CANCELLATION.compare_exchange(-1, 0, Ordering::SeqCst, Ordering::SeqCst);
}

pub(crate) fn resume_cancellation() {
    #[cfg(unix)]
    if let Some(signal) = cancelled() {
        CANCELLATION.store(0, Ordering::SeqCst);
        // SAFETY: restore and redeliver the original termination signal.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
}

#[cfg(unix)]
extern "C" fn on_signal(signal: libc::c_int) {
    if CANCELLATION
        .compare_exchange(-1, signal, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        signal_registered_children(libc::SIGKILL);
        return;
    }
    signal_registered_children(libc::SIGTERM);
    // The default action, delivered once this handler returns: the runner
    // dies of the signal exactly as it did before the guard existed.
    // SAFETY: both calls are async-signal-safe; `signal` came from the kernel.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// Installs `on_signal` for each of `signals`, returning the dispositions it
/// replaced; when one cannot be installed, those already installed are put
/// back and the error is returned.
#[cfg(unix)]
fn install_handlers(signals: &[libc::c_int]) -> io::Result<Vec<(libc::c_int, libc::sighandler_t)>> {
    let mut previous = Vec::new();
    for &signal in signals {
        // SAFETY: installs a handler that is async-signal-safe
        // (see `on_signal`); the old disposition is kept to restore.
        let old = unsafe {
            libc::signal(
                signal,
                on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
            )
        };
        if old == libc::SIG_ERR {
            let error = io::Error::last_os_error();
            for (installed, disposition) in previous.drain(..).rev() {
                // SAFETY: restores a disposition `signal` returned.
                unsafe {
                    libc::signal(installed, disposition);
                }
            }
            return Err(error);
        }
        previous.push((signal, old));
    }
    Ok(previous)
}

/// Installs the handlers for the guard's lifetime and restores the previous
/// dispositions when dropped. Guards nest: only the outermost installs.
pub struct ChildSignalGuard {
    #[cfg(unix)]
    previous: Vec<(libc::c_int, libc::sighandler_t)>,
}

impl ChildSignalGuard {
    pub fn install() -> Self {
        #[cfg(unix)]
        {
            let mut previous = Vec::new();
            if GUARDS.fetch_add(1, Ordering::SeqCst) == 0 {
                // `signal` refuses only a signal that is no signal, or one
                // no handler may take (SIGKILL, SIGSTOP).
                previous = install_handlers(&[libc::SIGHUP, libc::SIGINT, libc::SIGTERM])
                    .expect("SIGHUP, SIGINT and SIGTERM take a handler");
            }
            Self { previous }
        }
        #[cfg(not(unix))]
        {
            if GUARDS.fetch_add(1, Ordering::SeqCst) == 0 {
                #[cfg(windows)]
                windows_job::create();
            }
            Self {}
        }
    }
}

impl Drop for ChildSignalGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        for (signal, disposition) in self.previous.drain(..).rev() {
            // SAFETY: restores a disposition `signal` returned when installing.
            unsafe {
                libc::signal(signal, disposition);
            }
        }
        let outermost = GUARDS.fetch_sub(1, Ordering::SeqCst) == 1;
        #[cfg(windows)]
        if outermost {
            windows_job::release();
        }
        #[cfg(not(windows))]
        let _ = outermost;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// The deadline and the signal handlers are the process's, and a test that
    /// starts a deadline kills whatever another test runs meanwhile: each test
    /// here holds this while it runs.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A child that leads a group of its own is signalled with its group:
    /// what it started stops too.
    #[cfg(unix)]
    #[test]
    fn a_registered_group_is_signalled_whole() {
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        let _serial = serial();
        let mut child = Command::new("sh")
            .args(["-c", "sleep 60 & echo $!; wait"])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let started: i32 = line.trim().parse().unwrap();
        let registered = register_group(&child);
        signal_registered_children(libc::SIGTERM);
        drop(registered);
        child.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        // SAFETY: signal 0 only asks whether the process is there.
        while unsafe { libc::kill(started, 0) } == 0 {
            assert!(
                Instant::now() < deadline,
                "what the group started outlived it"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A streamed child is read whole, both streams, whatever is shown of
    /// its standard output on the way.
    #[test]
    fn a_streamed_child_is_recorded_whole() {
        let _serial = serial();
        let output = output_streamed(
            Command::new("sh").args([
                "-c",
                "echo kept; echo dropped; printf tail; echo err >&2; exit 3",
            ]),
            |line| !line.starts_with(b"dropped"),
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"kept\ndropped\ntail");
        assert_eq!(output.stderr, b"err\n");
        assert!(test_output(&mut Command::new("/no/such/program"), Some(|_| true), None).is_err());
        // A child whose end cannot be waited for is an error, though it ran.
        assert!(
            crate::fault::during("wait", || test_output(
                Command::new("sh").args(["-c", "echo ran"]),
                Some(|_| true),
                None
            ))
            .is_err()
        );
    }

    #[test]
    fn a_case_deadline_covers_inherited_pipes_and_shutdown_after_closing_them() {
        let _serial = serial();
        let (quiet, expired) = test_output(
            Command::new("sh").args(["-c", "echo quiet >&2"]),
            None,
            Some(Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(quiet.stderr, b"quiet\n");
        assert!(!expired);
        for script in [
            "sleep 30 & exit 0",
            "exec 1>&-; sleep 30",
            "exec 1>&- 2>&-; sleep 30",
        ] {
            let start = Instant::now();
            let (_, expired) = test_output(
                Command::new("sh").args(["-c", script]),
                None,
                Some(Duration::from_millis(300)),
            )
            .unwrap();
            assert!(
                expired && start.elapsed() < Duration::from_secs(15),
                "{script}"
            );
        }
    }

    /// Past its deadline a child that ignores SIGTERM is killed once the
    /// grace runs out, and no other command starts until the next deadline.
    #[test]
    fn a_deadline_kills_what_ignores_it_and_starts_nothing_after() {
        let _serial = serial();
        let started = Instant::now();
        let mut command = Command::new("sleep");
        process_group(command.arg("30"));
        let mut late = piped(&mut command).unwrap();
        let deadline =
            Deadline::start(Some(Duration::from_millis(200)), Duration::from_millis(200));
        let stubborn =
            output(Command::new("sh").args(["-c", "trap '' TERM; exec sleep 30"])).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(stubborn.status.code(), None, "killed by a signal");
        assert!(deadline_passed());
        assert_eq!(deadline.passed(), Some(200));
        // The child was launched before the deadline but registered
        // after it, so it missed both signals from the deadline itself.
        let _registered = register_case(&mut late);
        assert!(exits_within(&mut late, Duration::from_secs(5)));
        let refused = output(&mut Command::new("true")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
        drop(deadline);
        // The next run starts with no deadline passed.
        let _none = Deadline::start(None, Duration::ZERO);
        assert!(!deadline_passed());
        assert!(output(&mut Command::new("true")).is_ok());
    }

    fn sleeper() -> Child {
        Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn exits_within(child: &mut Child, limit: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// The disposition `signal` has now.
    fn disposition(signal: libc::c_int) -> libc::sighandler_t {
        // SAFETY: a null new action only reads the current one.
        unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut current), 0);
            current.sa_sigaction
        }
    }

    #[test]
    fn a_handler_that_cannot_be_installed_puts_back_those_that_were() {
        let _serial = serial();
        // SIGKILL cannot be caught; SIGUSR2, installed before it, must be
        // left as it was found.
        let before = disposition(libc::SIGUSR2);
        assert!(install_handlers(&[libc::SIGUSR2, libc::SIGKILL]).is_err());
        assert_eq!(disposition(libc::SIGUSR2), before);
        // The first failing has nothing to put back; no signal installs none.
        assert!(install_handlers(&[libc::SIGKILL]).is_err());
        assert!(install_handlers(&[]).unwrap().is_empty());
    }

    #[test]
    fn only_the_outermost_guard_installs_and_restores_handlers() {
        let _serial = serial();
        let outer = ChildSignalGuard::install();
        let inner = ChildSignalGuard::install();
        assert!(
            inner.previous.is_empty(),
            "a nested guard replaced handlers"
        );
        drop(inner);
        drop(outer);
    }

    #[test]
    fn dropping_an_untracked_registration_frees_no_slot() {
        let _serial = serial();
        let mut child = sleeper();
        let registration = register(&child);
        let slot = registration.slot.unwrap();
        drop(RegisteredChild { slot: None });
        assert_eq!(CHILDREN[slot].load(Ordering::SeqCst), child.id());
        drop(registration);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_registered_child_receives_the_signal_and_a_released_one_does_not() {
        let _serial = serial();
        let _guard = ChildSignalGuard::install();
        let mut tracked = sleeper();
        let mut released = sleeper();
        let registration = register(&tracked);
        drop(register(&released));

        // What the handler does, without dying of the signal ourselves.
        signal_registered_children(libc::SIGTERM);

        assert!(
            exits_within(&mut tracked, Duration::from_secs(5)),
            "the registered child was not signalled"
        );
        assert!(
            released.try_wait().unwrap().is_none(),
            "a child whose registration was dropped must not be signalled"
        );
        drop(registration);
        released.kill().unwrap();
        released.wait().unwrap();
    }
    /// A pipe that fails part way ends the reading there, with what was read
    /// before it kept.
    #[test]
    fn a_pipe_that_fails_ends_what_is_read_from_it() {
        let _serial = serial();
        struct Failing(usize);
        impl std::io::Read for Failing {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::Error::other("closed"));
                }
                self.0 -= 1;
                buffer[0] = b'x';
                Ok(1)
            }
        }
        let mut seen = 0;
        assert_eq!(read_all(Failing(3), |chunk| seen += chunk.len()), b"xxx");
        assert_eq!(seen, 3);
        assert_eq!(read_all(&b"ab"[..], |_| {}), b"ab");
        assert!(read_all(Failing(0), |_| panic!("nothing was read")).is_empty());
    }
}
