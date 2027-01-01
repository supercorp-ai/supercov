//! Privacy-preserving child-process supervision for arbitrary test commands.

use crate::fault_process::Launch;
// Descriptor and watchdog handling reads the filesystem only on Unix; on
// Windows the module path is unused and the first Windows build said so.
#[cfg(unix)]
use std::fs;
use std::{
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicI32, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use supercov_contracts::{
    COMMAND_TERMINATION_GRACE_MS, COMMAND_TIMEOUT_EXIT_CODE, DEFAULT_DIAGNOSTIC_INTERVAL_MS,
};

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Wakes the wait for a command as it ends: only looked at every
/// [`POLL_INTERVAL`], each command took half of one longer than it ran.
#[cfg(unix)]
struct Ended {
    receiver: std::sync::mpsc::Receiver<()>,
    /// Kept, so that a wait after the command's end is the interval's.
    _sender: std::sync::mpsc::Sender<()>,
}

#[cfg(unix)]
impl Ended {
    fn watch(child: &Child) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        let ended = sender.clone();
        let pid = child.id();
        // Without a thread the wait is the interval's.
        let _ = crate::threads::background_named("supercov-command-end", move || {
            // SAFETY: zero is a valid `siginfo_t`, which the call fills in.
            let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
            // Left to be reaped (`WNOWAIT`) by the look this wakes. One
            // reaped before is no child any more, and a signal may cut the
            // call short: the wait is then looked over early, no more.
            // SAFETY: `info` is live for the call.
            unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) };
            let _ = ended.send(());
        });
        Self {
            receiver,
            _sender: sender,
        }
    }

    /// Wait for the command to end, up to `interval`.
    fn wait(&self, _child: &Child, interval: Duration) {
        let _ = self.receiver.recv_timeout(interval);
    }
}

#[cfg(windows)]
struct Ended;

#[cfg(windows)]
impl Ended {
    fn watch(_child: &Child) -> Self {
        Self
    }

    /// Wait for the command to end, up to `interval`.
    fn wait(&self, child: &Child, interval: Duration) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: the child owns its process handle for the call.
        unsafe {
            WaitForSingleObject(child.as_raw_handle(), interval.as_millis() as u32);
        }
    }
}

/// How often a command told to end is looked over again for process groups
/// its descendants made since (a web server its test runner started all the
/// same), each of which is told too.
#[cfg(unix)]
const DETACHED_RESCAN_INTERVAL: Duration = Duration::from_millis(100);

#[cfg(unix)]
use std::os::{
    fd::{AsRawFd, FromRawFd, OwnedFd},
    unix::{ffi::OsStrExt as _, process::CommandExt as _},
};

#[derive(Debug)]
pub enum SupervisionError {
    InvalidMilliseconds {
        name: String,
    },
    EmptyCommand,
    Spawn {
        program: OsString,
        source: io::Error,
    },
    Wait(io::Error),
    Signal(io::Error),
    PlatformOperation {
        operation: &'static str,
        source: io::Error,
    },
    UnsupportedPlatform(&'static str),
}

/// The error of a file that may not be run: EACCES, or Windows' access
/// denied. EPERM is a step of Supercov's own refused.
#[cfg(windows)]
const NOT_RUNNABLE: i32 = 5;
#[cfg(not(windows))]
const NOT_RUNNABLE: i32 = 13;

impl std::fmt::Display for SupervisionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMilliseconds { name } => {
                write!(
                    formatter,
                    "{name} must be a positive integer number of milliseconds"
                )
            }
            Self::EmptyCommand => write!(formatter, "test command must not be empty"),
            // Said by kind, which every platform reports alike, before the
            // platform's own words: Windows looks a program up itself and
            // has its own for one that is not there.
            Self::Spawn { program, source } => {
                let kind = match source.kind() {
                    std::io::ErrorKind::NotFound => "no such program: ",
                    _ if source.raw_os_error() == Some(NOT_RUNNABLE) => "not allowed to run: ",
                    _ => "",
                };
                write!(
                    formatter,
                    "could not spawn {}: {kind}{source}",
                    program.to_string_lossy()
                )
            }
            Self::Wait(error) => write!(formatter, "could not wait for test command: {error}"),
            Self::Signal(error) => {
                write!(formatter, "could not install signal forwarding: {error}")
            }
            Self::PlatformOperation { operation, source } => {
                write!(formatter, "could not {operation}: {source}")
            }
            Self::UnsupportedPlatform(reason) => write!(
                formatter,
                "unsupported process supervision platform: {reason}"
            ),
        }
    }
}

impl std::error::Error for SupervisionError {}

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: OsString,
    pub arguments: Vec<OsString>,
    pub cwd: PathBuf,
    /// `None` inherits the supervisor environment. `Some` clears it first and
    /// installs exactly these values.
    pub environment: Option<Vec<(OsString, OsString)>>,
    /// When set, stdout and stderr are merged into this newly-created file.
    /// The orchestration layer owns publication and cleanup of the file.
    pub captured_output: Option<PathBuf>,
    /// Whether a failed command's captured output is kept where it was
    /// written, once shown: a strong pass keeps its rounds' logs, a failed
    /// round's above all.
    pub keep_failed_output: bool,
    /// When set, what the command prints is passed on with these names put
    /// right. A stream that is a terminal is still the command's own.
    pub console: Option<ConsoleNames>,
}

/// How what a command prints names the project where it named Supercov's
/// copy.
#[derive(Debug, Clone, Default)]
pub struct ConsoleNames {
    /// Each spelling of the copy's directory with the project's, longest
    /// first.
    pub places: Vec<(String, String)>,
    /// How a tool that names a file from where it runs reaches the project
    /// from the copy: `../../../../`.
    pub up_to_the_project: Option<String>,
    /// Keeps the lines the caller reads itself, as the command printed them.
    pub heard: Option<HeardLines>,
}

/// The lines of a command's output its caller wants, among all it prints.
#[derive(Debug, Clone)]
pub struct HeardLines {
    wanted: fn(&str) -> bool,
    lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

/// The most lines [`HeardLines`] keeps: a suite may print without end.
const HEARD_LIMIT: usize = 1000;

impl HeardLines {
    pub fn new(wanted: fn(&str) -> bool) -> Self {
        Self {
            wanted,
            lines: std::sync::Arc::default(),
        }
    }

    /// Keep the wanted lines of `printed`.
    fn hear(&self, printed: &[u8]) {
        let printed = String::from_utf8_lossy(printed);
        let mut lines = self.lines.lock().unwrap_or_else(|error| error.into_inner());
        let room = HEARD_LIMIT - lines.len();
        lines.extend(
            printed
                .lines()
                .filter(|line| (self.wanted)(line))
                .take(room)
                .map(str::to_owned),
        );
    }

    /// What was heard, one line after another.
    pub fn text(&self) -> String {
        let lines = self.lines.lock().unwrap_or_else(|error| error.into_inner());
        lines.join("\n")
    }
}

impl ConsoleNames {
    fn hear(&self, printed: &[u8]) {
        if let Some(heard) = &self.heard {
            heard.hear(printed);
        }
    }

    /// One line as the command would have printed it in the project.
    pub fn line<'a>(&self, line: &'a str) -> std::borrow::Cow<'a, str> {
        let named = crate::workspace::project_named(line, &self.places);
        let text = named.as_deref().unwrap_or(line);
        let Some(up) = self.up_to_the_project.as_deref() else {
            return named.map_or(line.into(), Into::into);
        };
        let Some(relative) = relative_to_the_project(text, up) else {
            return named.map_or(line.into(), Into::into);
        };
        relative.into()
    }
}

/// A path written from the copy up to the project (`../../../../pkg/a.go`),
/// as it is written from the project: `pkg/a.go`, and `./a.go` for a file of
/// the directory itself, which is how Go writes one. Either separator.
fn relative_to_the_project(text: &str, up: &str) -> Option<String> {
    let other = up.replace('/', "\\");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some((at, prefix)) = [up, other.as_str()]
        .into_iter()
        .filter_map(|prefix| Some((rest.find(prefix)?, prefix)))
        .min_by_key(|(at, _)| *at)
    {
        let before = &rest[..at];
        let after = &rest[at + prefix.len()..];
        // Where a path begins, and not further up than the project.
        let begins = before.chars().next_back().is_none_or(|last| {
            !(last.is_alphanumeric() || matches!(last, '.' | '/' | '\\' | '_' | '-'))
        });
        if !begins || after.starts_with("..") {
            out.push_str(&rest[..at + prefix.len()]);
            rest = after;
            continue;
        }
        out.push_str(before);
        let name = after
            .split(|next: char| next == ':' || next.is_whitespace())
            .next()
            .unwrap_or_default();
        if !name.contains(['/', '\\']) {
            out.push('.');
            out.push_str(&prefix[prefix.len() - 1..]);
        }
        rest = after;
        changed = true;
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// The streams of a child whose output is passed on line by line.
struct Relays(Vec<std::sync::mpsc::Receiver<()>>);

/// Where each relayed stream is passed on to: this process's own output, by
/// a handle of its own. Rust's `stderr()` is one lock, the caller that
/// reports the run holds it for as long as the command runs, and a relay
/// writing through it waited for the command to end before its first line.
#[derive(Default)]
struct RelayTargets {
    stdout: Option<std::fs::File>,
    stderr: Option<std::fs::File>,
    /// Both streams go to one place (`2>&1`, a CI log), and the command
    /// writes both down this one pipe: two pipes read by two threads would
    /// pass its lines on in an order it did not write them in. Passed on
    /// through the stderr handle.
    both: Option<(io::PipeReader, std::fs::File)>,
    /// Streams that are a terminal, each read from a terminal of its own.
    #[cfg(unix)]
    terminals: Vec<Terminal>,
}

/// A terminal the command writes to in place of the user's, so that what it
/// writes can be put right on the way and the command still sees a terminal:
/// its colours, its width and its progress lines stay as they were.
#[cfg(unix)]
struct Terminal {
    /// The end this process reads what the command wrote from.
    ours: std::fs::File,
    /// The user's terminal, where it is passed on to.
    real: std::fs::File,
}

#[cfg(unix)]
impl Terminal {
    /// A terminal of the size and settings of `real`, and the end of it the
    /// command is given.
    fn like(real: std::fs::File) -> Option<(Self, std::fs::File)> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: both structures are plain data the calls fill in, and the
        // descriptors `openpty` returns are owned by nothing else.
        unsafe {
            let mut settings: libc::termios = std::mem::zeroed();
            let mut size: libc::winsize = std::mem::zeroed();
            if libc::tcgetattr(real.as_raw_fd(), &mut settings) != 0
                || crate::fault::libc("terminal-size", libc::ENOTTY, || {
                    libc::ioctl(real.as_raw_fd(), libc::TIOCGWINSZ, &mut size)
                }) != 0
            {
                return None;
            }
            // What the command writes is passed on byte for byte; the
            // user's terminal ends each line as it always did.
            settings.c_oflag &= !libc::OPOST;
            let (mut ours, mut theirs) = (-1, -1);
            // Raw pointers: Linux declares the last two as read only, macOS
            // does not.
            if crate::fault::libc("openpty", libc::ENOENT, || {
                libc::openpty(
                    &mut ours,
                    &mut theirs,
                    std::ptr::null_mut(),
                    &raw mut settings,
                    &raw mut size,
                )
            }) != 0
            {
                return None;
            }
            let ours = std::fs::File::from_raw_fd(ours);
            let theirs = std::fs::File::from_raw_fd(theirs);
            for end in [&ours, &theirs] {
                // Neither end is for a process this one starts, other than
                // as the stream `Command` makes of it.
                libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Some((Self { ours, real }, theirs))
        }
    }

    /// Gives the command's terminal the size the user's has now.
    fn resize(&self) {
        use std::os::fd::AsRawFd;
        // SAFETY: `size` is plain data the first call fills in.
        unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            if libc::ioctl(self.real.as_raw_fd(), libc::TIOCGWINSZ, &mut size) == 0 {
                libc::ioctl(self.ours.as_raw_fd(), libc::TIOCSWINSZ, &size);
            }
        }
    }

    /// Waits for the command to write, up to `wait`.
    fn written(&self, wait: Duration) -> bool {
        use std::os::fd::AsRawFd;
        let mut poll = libc::pollfd {
            fd: self.ours.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one descriptor this process owns.
        unsafe { libc::poll(&mut poll, 1, wait.as_millis() as libc::c_int) > 0 }
    }
}

/// Whether two handles are one file, pipe or device.
#[cfg(unix)]
pub(crate) fn one_place(left: &std::fs::File, right: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.metadata()
        .ok()
        .zip(right.metadata().ok())
        .is_some_and(|(left, right)| left.dev() == right.dev() && left.ino() == right.ino())
}

#[cfg(not(unix))]
pub(crate) fn one_place(_left: &std::fs::File, _right: &std::fs::File) -> bool {
    false
}

#[cfg(unix)]
pub(crate) fn own_handle(stream: &impl std::os::fd::AsFd) -> Option<std::fs::File> {
    stream.as_fd().try_clone_to_owned().ok().map(Into::into)
}

#[cfg(windows)]
pub(crate) fn own_handle(stream: &impl std::os::windows::io::AsHandle) -> Option<std::fs::File> {
    stream.as_handle().try_clone_to_owned().ok().map(Into::into)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn own_handle<T>(_stream: &T) -> Option<std::fs::File> {
    None
}

/// How long a stream is still read after the command has ended. It ends with
/// the command unless a process the command left behind holds it open.
pub(crate) const RELAY_GRACE: Duration = Duration::from_secs(2);

impl Relays {
    /// Ask for a pipe on each stream that is not a terminal and can be
    /// written to by a handle of its own.
    fn request(command: &mut Command, names: Option<&ConsoleNames>) -> RelayTargets {
        use std::io::IsTerminal;
        if names.is_none() {
            return RelayTargets::default();
        }
        Self::request_for(
            command,
            (io::stdout().is_terminal(), own_handle(&io::stdout())),
            (io::stderr().is_terminal(), own_handle(&io::stderr())),
        )
    }

    /// [`Relays::request`] for this process's `stdout` and `stderr`: whether
    /// each is a terminal, and a handle of its own to it.
    fn request_for(
        command: &mut Command,
        (stdout_is_terminal, stdout): (bool, Option<std::fs::File>),
        (stderr_is_terminal, stderr): (bool, Option<std::fs::File>),
    ) -> RelayTargets {
        let mut targets = RelayTargets::default();
        let (stdout, stdout_terminal) = if stdout_is_terminal {
            (None, stdout)
        } else {
            (stdout, None)
        };
        let (stderr, stderr_terminal) = if stderr_is_terminal {
            (None, stderr)
        } else {
            (stderr, None)
        };
        targets.stdout = stdout;
        targets.stderr = stderr;
        #[cfg(not(unix))]
        let _ = (stdout_terminal, stderr_terminal);
        #[cfg(unix)]
        {
            match (stdout_terminal, stderr_terminal) {
                // One terminal for both, so the command's lines keep their order.
                (Some(stdout), Some(stderr)) if one_place(&stdout, &stderr) => {
                    if let Some((terminal, theirs)) = Terminal::like(stdout)
                        && let Ok(second) =
                            crate::fault::io("terminal-clone", io::ErrorKind::Other, || {
                                theirs.try_clone()
                            })
                    {
                        command.stdout(theirs).stderr(second);
                        targets.terminals.push(terminal);
                    }
                }
                (stdout, stderr) => {
                    if let Some((terminal, theirs)) = stdout.and_then(Terminal::like) {
                        command.stdout(theirs);
                        targets.terminals.push(terminal);
                    }
                    if let Some((terminal, theirs)) = stderr.and_then(Terminal::like) {
                        command.stderr(theirs);
                        targets.terminals.push(terminal);
                    }
                }
            }
        }
        if let (Some(stdout), Some(stderr)) = (&targets.stdout, &targets.stderr)
            && one_place(stdout, stderr)
            && let Ok((reader, writer)) =
                crate::fault::io("output-pipe", io::ErrorKind::Other, io::pipe)
            && let Ok(second) =
                crate::fault::io("output-clone", io::ErrorKind::Other, || writer.try_clone())
        {
            command.stdout(writer).stderr(second);
            targets.both = targets.stderr.take().map(|to| (reader, to));
            return targets;
        }
        if targets.stdout.is_some() {
            command.stdout(Stdio::piped());
        }
        if targets.stderr.is_some() {
            command.stderr(Stdio::piped());
        }
        targets
    }

    fn start(
        child: &mut std::process::Child,
        targets: RelayTargets,
        names: Option<&ConsoleNames>,
        mut pipes: Option<&mut crate::cpp_streams::Pipes>,
    ) -> Self {
        let mut relays = Vec::new();
        if let Some(pipes) = pipes.as_deref_mut() {
            *pipes = Default::default();
        }
        let Some(names) = names else {
            return Self(relays);
        };
        #[cfg(unix)]
        for terminal in targets.terminals {
            relays.push(relay_terminal(terminal, names.clone()));
        }
        if let Some((pipe, to)) = targets.both {
            if let Some(pipes) = pipes.as_deref_mut() {
                pipes.given(&pipe);
            }
            relays.push(relay(pipe, to, names.clone()));
            return Self(relays);
        }
        if let (Some(pipe), Some(to)) = (child.stdout.take(), targets.stdout) {
            if let Some(pipes) = pipes.as_deref_mut() {
                pipes.given(&pipe);
            }
            relays.push(relay(pipe, to, names.clone()));
        }
        if let (Some(pipe), Some(to)) = (child.stderr.take(), targets.stderr) {
            if let Some(pipes) = pipes {
                pipes.given(&pipe);
            }
            relays.push(relay(pipe, to, names.clone()));
        }
        Self(relays)
    }

    fn finish(self) {
        for ended in self.0 {
            let _ = ended.recv_timeout(RELAY_GRACE);
        }
    }
}

/// A line longer than this is passed on in pieces.
const RELAY_LINE_LIMIT: usize = 64 * 1024;

fn relay(
    mut pipe: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
    names: ConsoleNames,
) -> std::sync::mpsc::Receiver<()> {
    let (ended, wait) = std::sync::mpsc::channel();
    crate::threads::background(move || {
        let mut pass = |bytes: &[u8]| -> io::Result<()> {
            names.hear(bytes);
            match std::str::from_utf8(bytes) {
                Ok(text) => to.write_all(names.line(text).as_bytes())?,
                Err(_) => to.write_all(bytes)?,
            }
            to.flush()
        };
        let mut pending = Vec::new();
        let mut buffer = [0_u8; 8192];
        'relay: loop {
            let read = match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            pending.extend_from_slice(&buffer[..read]);
            let mut passed = 0;
            while let Some(end) = pending[passed..].iter().position(|byte| *byte == b'\n') {
                // Whoever reads this has gone: the command is told so by
                // its next write, as it would have been.
                if pass(&pending[passed..=passed + end]).is_err() {
                    pending.clear();
                    break 'relay;
                }
                passed += end + 1;
            }
            pending.drain(..passed);
            if pending.len() > RELAY_LINE_LIMIT {
                let gone = pass(&pending).is_err();
                pending.clear();
                if gone {
                    break;
                }
            }
        }
        if !pending.is_empty() {
            let _ = pass(&pending);
        }
        let _ = ended.send(());
    });
    wait
}

/// How long the end of a line is waited for once its beginning has come. A
/// prompt or a progress line has no end and is passed on after this; a name
/// is put right only in text that is passed on together, and a command
/// writes a line at once.
#[cfg(unix)]
const TERMINAL_LINE_WAIT: Duration = Duration::from_millis(40);

/// How often the command's terminal is given the size of the user's.
#[cfg(unix)]
const TERMINAL_SIZE_EVERY: Duration = Duration::from_millis(250);

/// Passes on what a command writes to its terminal as it writes it: whole
/// lines at once, and what is not yet a line after a moment.
#[cfg(unix)]
fn relay_terminal(mut terminal: Terminal, names: ConsoleNames) -> std::sync::mpsc::Receiver<()> {
    let (ended, wait) = std::sync::mpsc::channel();
    crate::threads::background(move || {
        // The terminal this process holds open duplicates.
        let mut to = terminal
            .real
            .try_clone()
            .expect("an open terminal duplicates");
        let mut pass = |bytes: &[u8]| -> io::Result<()> {
            names.hear(bytes);
            match std::str::from_utf8(bytes) {
                Ok(text) => to.write_all(names.line(text).as_bytes())?,
                Err(_) => to.write_all(bytes)?,
            }
            to.flush()
        };
        let mut pending: Vec<u8> = Vec::new();
        let mut buffer = [0_u8; 8192];
        let mut sized = Instant::now();
        loop {
            let wait = if pending.is_empty() {
                TERMINAL_SIZE_EVERY
            } else {
                TERMINAL_LINE_WAIT
            };
            if !terminal.written(wait) {
                if !pending.is_empty() {
                    if pass(&pending).is_err() {
                        break;
                    }
                    pending.clear();
                }
                if sized.elapsed() >= TERMINAL_SIZE_EVERY {
                    terminal.resize();
                    sized = Instant::now();
                }
                continue;
            }
            // The last process holding the other end has gone: a read of
            // nothing on macOS, an error on Linux.
            let read = match crate::fault::io("terminal-read", io::ErrorKind::Interrupted, || {
                terminal.ours.read(&mut buffer)
            }) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // Nothing on macOS, an error on Linux: the same hang-up.
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            pending.extend_from_slice(&buffer[..read]);
            if let Some(end) = pending.iter().rposition(|byte| *byte == b'\n') {
                if pass(&pending[..=end]).is_err() {
                    break;
                }
                pending.drain(..=end);
            }
            if pending.len() > RELAY_LINE_LIMIT {
                if pass(&pending).is_err() {
                    break;
                }
                pending.clear();
            }
        }
        if !pending.is_empty() {
            let _ = pass(&pending);
        }
        let _ = ended.send(());
    });
    wait
}

impl CommandSpec {
    pub fn command(&self) -> Result<Command, SupervisionError> {
        if self.program.is_empty() {
            return Err(SupervisionError::EmptyCommand);
        }
        let mut command = Command::new(self.resolved_program());
        command
            .args(&self.arguments)
            .current_dir(&self.cwd)
            .stdin(Stdio::inherit());
        if let Some(path) = &self.captured_output {
            let output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|source| SupervisionError::PlatformOperation {
                    operation: "create captured process output",
                    source,
                })?;
            // A file just opened duplicates.
            let errors = output.try_clone().expect("a file just opened duplicates");
            command
                .stdout(Stdio::from(output))
                .stderr(Stdio::from(errors));
        } else {
            command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        }
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().cloned());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED,
            };
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
        }
        Ok(command)
    }
}

impl CommandSpec {
    /// Windows finds `foo.exe` for a bare `foo` and nothing else, while a
    /// gem's or npm's executable there is a `.bat` or `.cmd` shim: `rspec`
    /// failed with "program not found" with `rspec.bat` sitting on PATH.
    /// Resolve the program the way the shell does -- every PATH entry, every
    /// PATHEXT extension -- so the standard library sees the extension and
    /// runs a batch file through cmd.exe with its own quoting.
    #[cfg(windows)]
    fn resolved_program(&self) -> OsString {
        // Variable names are case-insensitive there, and PATH is usually
        // spelled `Path`.
        let variable = |name: &str| match &self.environment {
            Some(environment) => environment
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone()),
            None => std::env::var_os(name),
        };
        resolve_program_with(
            &self.program,
            &self.cwd,
            variable("PATH"),
            variable("PATHEXT"),
        )
    }

    #[cfg(not(windows))]
    fn resolved_program(&self) -> OsString {
        self.program.clone()
    }
}

/// The host-independent half of program resolution, so it is tested on every
/// host. A bare name is looked for in each PATH directory, a name with a
/// separator relative to the working directory; in either place a candidate
/// carrying a PATHEXT extension wins over the bare file, as in cmd.exe,
/// because an extensionless script cannot be started on Windows even when it
/// exists. A program nothing matches is returned unchanged so the operating
/// system reports the failure in its own words.
#[cfg_attr(not(windows), allow(dead_code))]
fn resolve_program_with(
    program: &OsStr,
    cwd: &Path,
    path: Option<OsString>,
    pathext: Option<OsString>,
) -> OsString {
    find_program_with(program, cwd, path, pathext).unwrap_or_else(|| program.to_owned())
}

/// Whether `program` names something a test command could start from `cwd`:
/// a file in a PATH directory, or at a path with a separator, that this
/// host can execute -- on Windows by its PATHEXT extension, as cmd.exe finds
/// it; elsewhere by an execute permission.
pub fn is_program(program: &str, cwd: &Path) -> bool {
    #[cfg(windows)]
    {
        let variable = |name: &str| {
            std::env::vars_os()
                .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        };
        let pathext = variable("PATHEXT");
        find_program_with(OsStr::new(program), cwd, variable("PATH"), pathext.clone())
            .is_some_and(|found| has_pathext_extension(Path::new(&found), pathext))
    }
    #[cfg(not(windows))]
    {
        is_program_with(program, cwd, std::env::var_os("PATH"))
    }
}

/// Whether `found` ends in an extension Windows starts a program by: the
/// resolver also returns a named file such as `package.json`, which a shell
/// would open, not run.
#[cfg_attr(not(windows), allow(dead_code))]
fn has_pathext_extension(found: &Path, pathext: Option<OsString>) -> bool {
    let pathext = pathext
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
    found.extension().is_some_and(|extension| {
        pathext.to_string_lossy().split(';').any(|listed| {
            listed
                .trim_start_matches('.')
                .eq_ignore_ascii_case(&extension.to_string_lossy())
        })
    })
}

#[cfg(not(windows))]
pub(crate) fn is_program_with(program: &str, cwd: &Path, path: Option<OsString>) -> bool {
    which(program, cwd, path.as_deref()).is_some()
}

/// The file `program` names, as [`is_program`] finds it.
#[cfg(not(windows))]
pub(crate) fn which(program: &str, cwd: &Path, path: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |candidate: &Path| {
        std::fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        return Some(cwd.join(program)).filter(|named| executable(named));
    }
    path.map(|path| std::env::split_paths(path).collect::<Vec<_>>())
        .unwrap_or_default()
        .iter()
        // An empty PATH entry is the working directory, as the shell reads it.
        .map(|directory| {
            if directory.as_os_str().is_empty() {
                cwd.join(program)
            } else {
                directory.join(program)
            }
        })
        .find(|candidate| executable(candidate))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn find_program_with(
    program: &OsStr,
    cwd: &Path,
    path: Option<OsString>,
    pathext: Option<OsString>,
) -> Option<OsString> {
    const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";
    let pathext = pathext
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_PATHEXT.into());
    let extensions = pathext
        .to_string_lossy()
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let directories = if program.to_string_lossy().contains(['\\', '/']) {
        vec![cwd.to_path_buf()]
    } else {
        path.map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default()
    };
    let is_file = |candidate: &Path| std::fs::metadata(candidate).is_ok_and(|meta| meta.is_file());
    for directory in directories {
        let base = directory.join(program);
        for extension in &extensions {
            let mut candidate = base.clone().into_os_string();
            candidate.push(extension);
            if is_file(Path::new(&candidate)) {
                return Some(candidate);
            }
        }
        if base.extension().is_some() && is_file(&base) {
            return Some(base.into_os_string());
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupervisionOptions {
    pub diagnostic_interval: Duration,
    pub timeout: Option<Duration>,
    pub termination_grace: Duration,
}

impl Default for SupervisionOptions {
    fn default() -> Self {
        Self {
            diagnostic_interval: Duration::from_millis(DEFAULT_DIAGNOSTIC_INTERVAL_MS),
            timeout: None,
            termination_grace: Duration::from_millis(COMMAND_TERMINATION_GRACE_MS),
        }
    }
}

impl SupervisionOptions {
    pub fn from_environment() -> Result<Self, SupervisionError> {
        Self::from_variables(|name| std::env::var(name).ok())
    }

    /// [`Self::from_environment`], with the variables `variable` gives.
    pub(crate) fn from_variables(
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, SupervisionError> {
        Ok(Self {
            diagnostic_interval: positive_milliseconds(
                variable("SUPERCOV_DIAGNOSTIC_INTERVAL_MS").as_deref(),
                "SUPERCOV_DIAGNOSTIC_INTERVAL_MS",
            )?
            .unwrap_or_else(|| Duration::from_millis(DEFAULT_DIAGNOSTIC_INTERVAL_MS)),
            timeout: positive_milliseconds(
                variable("SUPERCOV_COMMAND_TIMEOUT_MS").as_deref(),
                "SUPERCOV_COMMAND_TIMEOUT_MS",
            )?,
            termination_grace: Duration::from_millis(COMMAND_TERMINATION_GRACE_MS),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub parent_pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_tenths: Option<u64>,
    pub executable: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ForwardedSignal {
    Sighup,
    Sigint,
    Sigterm,
}

impl ForwardedSignal {
    /// The signal as a shell names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sighup => "SIGHUP",
            Self::Sigint => "SIGINT",
            Self::Sigterm => "SIGTERM",
        }
    }

    /// Every signal Supercov forwards, to read one back from its name.
    pub const ALL: [Self; 3] = [Self::Sighup, Self::Sigint, Self::Sigterm];

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Sighup => 129,
            Self::Sigint => 130,
            Self::Sigterm => 143,
        }
    }

    #[cfg(unix)]
    fn raw(self) -> i32 {
        match self {
            Self::Sighup => libc::SIGHUP,
            Self::Sigint => libc::SIGINT,
            Self::Sigterm => libc::SIGTERM,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisedResult {
    pub status: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub interrupted_signal: Option<ForwardedSignal>,
}

impl SupervisedResult {
    pub fn exit_code(&self) -> i32 {
        if self.timed_out {
            COMMAND_TIMEOUT_EXIT_CODE
        } else if let Some(signal) = self.interrupted_signal {
            signal.exit_code()
        } else {
            // A command a signal ended exits as a shell reports it: 128 plus
            // the signal, so 143 for SIGTERM and 137 for SIGKILL.
            self.status
                .or(self.signal.map(|signal| 128 + signal))
                .unwrap_or(128)
        }
    }
}

pub fn positive_milliseconds(
    value: Option<&str>,
    name: &str,
) -> Result<Option<Duration>, SupervisionError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let milliseconds = value
        .parse::<u64>()
        .ok()
        .filter(|milliseconds| *milliseconds > 0)
        .ok_or_else(|| SupervisionError::InvalidMilliseconds { name: name.into() })?;
    Ok(Some(Duration::from_millis(milliseconds)))
}

fn process_inventory() -> Vec<ProcessSnapshot> {
    use sysinfo::{ProcessRefreshKind, RefreshKind, System, UpdateKind};

    let system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_exe(UpdateKind::OnlyIfNotSet),
        ),
    );
    system
        .processes()
        .iter()
        // Linux lists a process's threads beside it as tasks of their own;
        // a thread keeps no command running that its process does not.
        .filter(|(_, process)| process.thread_kind().is_none())
        .map(|(pid, process)| ProcessSnapshot {
            pid: pid.as_u32(),
            parent_pid: process.parent().map_or(0, sysinfo::Pid::as_u32),
            state: Some(process_status(process.status()).into()),
            cpu_tenths: Some(process.accumulated_cpu_time() / 100),
            // Named by what it runs: a process's own name is its main
            // thread's, which Node renames `MainThread` on Linux.
            executable: process
                .exe()
                .and_then(Path::file_name)
                .or_else(|| Path::new(process.name()).file_name())
                .and_then(|value| value.to_str())
                .unwrap_or("unknown")
                .to_owned(),
        })
        .collect()
}

fn process_status(status: sysinfo::ProcessStatus) -> &'static str {
    use sysinfo::ProcessStatus;
    match status {
        ProcessStatus::Idle => "I",
        ProcessStatus::Run => "R",
        ProcessStatus::Sleep => "S",
        ProcessStatus::Stop => "T",
        ProcessStatus::Zombie => "Z",
        ProcessStatus::Tracing => "t",
        ProcessStatus::Dead => "X",
        ProcessStatus::Wakekill => "K",
        ProcessStatus::Waking => "W",
        ProcessStatus::Parked => "P",
        ProcessStatus::LockBlocked => "L",
        ProcessStatus::UninterruptibleDiskSleep => "D",
        ProcessStatus::Suspended => "S",
        ProcessStatus::Unknown(_) => "?",
    }
}

pub fn descendant_process_tree(root_pid: u32) -> Vec<ProcessSnapshot> {
    let inventory = process_inventory();
    let mut descendants = std::collections::BTreeSet::from([root_pid]);
    loop {
        let before = descendants.len();
        // This process is among them wherever processes can be listed.
        inventory.iter().for_each(|process| {
            if descendants.contains(&process.parent_pid) {
                descendants.insert(process.pid);
            }
        });
        if descendants.len() == before {
            break;
        }
    }
    let mut result = inventory
        .into_iter()
        .filter(|process| descendants.contains(&process.pid))
        .collect::<Vec<_>>();
    result.sort_by_key(|process| process.pid);
    result
}

/// A duration as diagnostics say it: `850ms`, `42s`, `3m07s`.
pub fn format_duration(milliseconds: u128) -> String {
    if milliseconds < 1_000 {
        return format!("{milliseconds}ms");
    }
    let seconds = (milliseconds + 500) / 1_000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    format!("{}m{:02}s", seconds / 60, seconds % 60)
}

pub fn format_process_diagnostic(
    root_pid: u32,
    elapsed: Duration,
    tree: &[ProcessSnapshot],
) -> String {
    let mut output = format!(
        "[supercov] command still running after {}",
        format_duration(elapsed.as_millis())
    );
    if tree.is_empty() {
        output.push_str(&format!("\n  pid={root_pid} process details unavailable"));
        return output;
    }
    // Not empty, as just checked.
    tree.iter().for_each(|process| {
        output.push_str(&format!(
            "\n  pid={} ppid={} exe={}",
            process.pid, process.parent_pid, process.executable
        ));
        if let Some(state) = &process.state {
            output.push_str(&format!(" state={state}"));
        }
        if let Some(cpu_tenths) = process.cpu_tenths {
            output.push_str(&format!(" cpu={}.{}s", cpu_tenths / 10, cpu_tenths % 10));
        }
    });
    output
}

#[cfg(unix)]
struct SignalFlags {
    _exclusive: MutexGuard<'static, ()>,
    previous: Vec<(i32, libc::sigaction)>,
}

#[cfg(unix)]
impl SignalFlags {
    fn install() -> Result<Self, SupervisionError> {
        if crate::fault::injected("signal-install") {
            return Err(SupervisionError::Signal(io::Error::other(
                "injected fault at signal-install",
            )));
        }
        Self::install_for(&[libc::SIGHUP, libc::SIGINT, libc::SIGTERM])
    }

    /// Records each of `signals` for the guard's lifetime; when one cannot
    /// be recorded, those already are put back as they were.
    fn install_for(signals: &[i32]) -> Result<Self, SupervisionError> {
        let exclusive = SIGNAL_HANDLER_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
        let mut previous = Vec::new();
        for &signal in signals {
            // SAFETY: zero is a valid initial state for `sigaction`; every
            // field used by the kernel is initialized below before the call.
            let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
            action.sa_sigaction = record_signal as *const () as usize;
            // SAFETY: `action.sa_mask` is a valid, writable signal set.
            unsafe { libc::sigemptyset(&mut action.sa_mask) };
            action.sa_flags = 0;
            // SAFETY: `old` is initialized by a successful `sigaction` call.
            let mut old = unsafe { std::mem::zeroed::<libc::sigaction>() };
            // SAFETY: pointers reference live `sigaction` values; a signal
            // that cannot be caught is refused, not installed.
            if unsafe { libc::sigaction(signal, &action, &mut old) } != 0 {
                for (installed, old) in previous.iter().rev() {
                    // SAFETY: restores a handler returned by `sigaction`.
                    let _ = unsafe { libc::sigaction(*installed, old, std::ptr::null_mut()) };
                }
                return Err(SupervisionError::Signal(io::Error::last_os_error()));
            }
            previous.push((signal, old));
        }
        Ok(Self {
            _exclusive: exclusive,
            previous,
        })
    }

    fn received(&self) -> Option<ForwardedSignal> {
        // A supervisor is shared by every concurrently running child in one
        // execution session. Keep the signal visible until the session guard
        // is dropped so every process group observes the same interruption.
        match RECEIVED_SIGNAL.load(Ordering::SeqCst) {
            libc::SIGHUP => Some(ForwardedSignal::Sighup),
            libc::SIGINT => Some(ForwardedSignal::Sigint),
            libc::SIGTERM => Some(ForwardedSignal::Sigterm),
            _ => None,
        }
    }
}

#[cfg(unix)]
impl Drop for SignalFlags {
    fn drop(&mut self) {
        for (signal, previous) in self.previous.drain(..).rev() {
            // SAFETY: `previous` came directly from a successful `sigaction`
            // call for the same signal and remains live for this call.
            let _ = unsafe { libc::sigaction(signal, &previous, std::ptr::null_mut()) };
        }
        RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
    }
}

#[cfg(unix)]
static SIGNAL_HANDLER_LOCK: Mutex<()> = Mutex::new(());
#[cfg(unix)]
static RECEIVED_SIGNAL: AtomicI32 = AtomicI32::new(0);

/// The last of SIGHUP, SIGINT and SIGTERM the process was sent while a
/// supervisor or an [`InterruptionRecorder`] listened, kept for good: a
/// supervisor's own record ends with it, and a strong pass reads this to end
/// in time whatever it is waiting on.
#[cfg(unix)]
static INTERRUPTION: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn record_signal(signal: i32) {
    RECEIVED_SIGNAL.store(signal, Ordering::SeqCst);
    INTERRUPTION.store(signal, Ordering::SeqCst);
}

/// SIGHUP, SIGINT and SIGTERM recorded ([`interruption`]) for as long as it
/// lives, instead of ending the process at once or, where the parent left
/// them ignored, not at all. A supervisor listens in its stead while it
/// runs a command, and puts it back.
#[cfg(unix)]
pub struct InterruptionRecorder {
    /// SIGHUP's, SIGINT's and SIGTERM's handlers before, in that order.
    previous: [(i32, libc::sigaction); 3],
}

#[cfg(unix)]
impl InterruptionRecorder {
    pub fn install() -> Self {
        let previous = [libc::SIGHUP, libc::SIGINT, libc::SIGTERM].map(|signal| {
            // SAFETY: zero is a valid initial state for `sigaction`; the
            // fields the kernel reads are set below.
            let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
            action.sa_sigaction = record_signal as *const () as usize;
            // SAFETY: `action.sa_mask` is a valid, writable signal set.
            unsafe { libc::sigemptyset(&mut action.sa_mask) };
            // SAFETY: `old` is written by the call; these three signals take
            // a handler, so the call does not fail.
            let mut old = unsafe { std::mem::zeroed::<libc::sigaction>() };
            // SAFETY: both pointers are to live `sigaction` values.
            unsafe { libc::sigaction(signal, &action, &mut old) };
            (signal, old)
        });
        Self { previous }
    }
}

#[cfg(unix)]
impl Drop for InterruptionRecorder {
    fn drop(&mut self) {
        // Always the three signals `install` took, put back in reverse.
        let restore = |(signal, previous): (i32, libc::sigaction)| {
            // SAFETY: `previous` came from `sigaction` for the same signal.
            unsafe { libc::sigaction(signal, &previous, std::ptr::null_mut()) };
        };
        let [hangup, interrupt, terminate] = self.previous;
        restore(terminate);
        restore(interrupt);
        restore(hangup);
    }
}

/// The signal the process was last sent while it listened (see
/// [`INTERRUPTION`]), if any.
#[cfg(unix)]
pub fn interruption() -> Option<ForwardedSignal> {
    match INTERRUPTION.load(Ordering::SeqCst) {
        libc::SIGHUP => Some(ForwardedSignal::Sighup),
        libc::SIGINT => Some(ForwardedSignal::Sigint),
        libc::SIGTERM => Some(ForwardedSignal::Sigterm),
        _ => None,
    }
}

/// Sends `signal` to this process, for whatever listens for it now: a
/// supervisor, which stops its command, or an [`InterruptionRecorder`].
#[cfg(unix)]
pub fn signal_self(signal: ForwardedSignal) {
    // SAFETY: a signal to this process, which a handler takes.
    unsafe { libc::kill(std::process::id() as i32, signal.raw()) };
}

/// Windows: a console's Ctrl-C reaches the supervisor's own handler alone.
#[cfg(not(unix))]
pub struct InterruptionRecorder;

#[cfg(not(unix))]
pub fn signal_self(_signal: ForwardedSignal) {}

#[cfg(not(unix))]
impl InterruptionRecorder {
    pub fn install() -> Self {
        Self
    }
}

#[cfg(not(unix))]
pub fn interruption() -> Option<ForwardedSignal> {
    None
}

#[cfg(windows)]
struct SignalFlags {
    _exclusive: MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl SignalFlags {
    fn install() -> Result<Self, SupervisionError> {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        let exclusive = SIGNAL_HANDLER_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
        // SAFETY: `record_console_signal` has the required system ABI and
        // remains installed only while this guard is alive.
        if unsafe { SetConsoleCtrlHandler(Some(record_console_signal), 1) } == 0 {
            return Err(SupervisionError::Signal(io::Error::last_os_error()));
        }
        Ok(Self {
            _exclusive: exclusive,
        })
    }

    fn received(&self) -> Option<ForwardedSignal> {
        match RECEIVED_SIGNAL.load(Ordering::SeqCst) {
            2 => Some(ForwardedSignal::Sigint),
            15 => Some(ForwardedSignal::Sigterm),
            _ => None,
        }
    }
}

#[cfg(windows)]
impl Drop for SignalFlags {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        // SAFETY: removes exactly the handler installed by `install`.
        let _ = unsafe { SetConsoleCtrlHandler(Some(record_console_signal), 0) };
        RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
    }
}

#[cfg(windows)]
static SIGNAL_HANDLER_LOCK: Mutex<()> = Mutex::new(());
#[cfg(windows)]
static RECEIVED_SIGNAL: AtomicI32 = AtomicI32::new(0);

#[cfg(windows)]
unsafe extern "system" fn record_console_signal(control: u32) -> i32 {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };

    match control {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => {
            RECEIVED_SIGNAL.store(2, Ordering::SeqCst);
            1
        }
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            RECEIVED_SIGNAL.store(15, Ordering::SeqCst);
            1
        }
        _ => 0,
    }
}

/// The exit code of what [`JobHandle::end`] ends, which no program has.
#[cfg(windows)]
pub(crate) const JOB_ENDED: i32 = 0x5C0F;

#[cfg(windows)]
pub(crate) struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

// A job-object handle is a process-wide kernel token, not a pointer into this
// thread's memory: assigning a process to it, terminating it and closing it are
// all safe from any thread, which is the same invariant std's OwnedHandle
// carries by being Send and Sync. Without these the raw HANDLE makes the whole
// supervisor !Sync on Windows, and the Rust test runner, which shares one
// supervisor across scoped threads, does not compile there -- the first
// Windows build found exactly that.
#[cfg(windows)]
unsafe impl Send for JobHandle {}
#[cfg(windows)]
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
impl JobHandle {
    pub(crate) fn new() -> Result<Self, SupervisionError> {
        Self::of(|_| {})
    }

    /// A job that may take only so much of a processor, and of memory.
    pub(crate) fn limited(
        processor: Duration,
        memory: Option<u64>,
    ) -> Result<Self, SupervisionError> {
        use windows_sys::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_JOB_TIME,
        };
        Self::of(|limits| {
            let basic = &mut limits.BasicLimitInformation;
            basic.LimitFlags |=
                JOB_OBJECT_LIMIT_JOB_TIME | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            // In tenths of a microsecond.
            basic.PerJobUserTimeLimit = (processor.as_nanos() / 100) as i64;
            if let Some(memory) = memory.and_then(|memory| usize::try_from(memory).ok()) {
                basic.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                limits.JobMemoryLimit = memory;
            }
        })
    }

    fn of(
        more: impl FnOnce(
            &mut windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        ),
    ) -> Result<Self, SupervisionError> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        // SAFETY: null security attributes and name create one private job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(SupervisionError::PlatformOperation {
                operation: "create a Windows Job Object",
                source: io::Error::last_os_error(),
            });
        }
        let job = Self(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        more(&mut limits);
        // SAFETY: the buffer is a live value of the exact information class
        // and length requested by SetInformationJobObject.
        if unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(SupervisionError::PlatformOperation {
                operation: "configure Windows Job Object containment",
                source: io::Error::last_os_error(),
            });
        }
        Ok(job)
    }

    pub(crate) fn assign(&self, child: &Child) -> Result<(), SupervisionError> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        // SAFETY: Child owns a live process handle with the rights granted by
        // CreateProcess; the job handle stays live for the complete plan.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle().cast()) } == 0 {
            return Err(SupervisionError::PlatformOperation {
                operation: "assign the suspended command to its Windows Job Object",
                source: io::Error::last_os_error(),
            });
        }
        Ok(())
    }

    pub(crate) fn terminate(&self) {
        self.end(1);
    }

    /// Ends all that is in the job with this exit code.
    pub(crate) fn end(&self, code: i32) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the handle owns this invocation's process tree. Failure can
        // only mean the tree has already exited, so termination is best effort.
        let _ = unsafe { TerminateJobObject(self.0, code.cast_unsigned()) };
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE makes this the final, crash-safe
        // containment boundary for descendants that outlive their root.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[cfg(windows)]
fn resume_suspended_process(pid: u32) -> Result<(), SupervisionError> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };

    // The stdlib exposes the process handle but not CreateProcess's primary
    // thread handle. Starting suspended, assigning the job, then resuming the
    // process-owned thread from a ToolHelp snapshot closes the escape race.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(SupervisionError::PlatformOperation {
            operation: "enumerate the suspended command threads",
            source: io::Error::last_os_error(),
        });
    }
    struct Snapshot(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for Snapshot {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    let _snapshot = Snapshot(snapshot);
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    if unsafe { Thread32First(snapshot, &raw mut entry) } == 0 {
        return Err(SupervisionError::PlatformOperation {
            operation: "read the suspended command thread snapshot",
            source: io::Error::last_os_error(),
        });
    }
    loop {
        if entry.th32OwnerProcessID == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(SupervisionError::PlatformOperation {
                    operation: "open the suspended command's primary thread",
                    source: io::Error::last_os_error(),
                });
            }
            // SAFETY: the handle identifies a suspended thread owned by the
            // just-created process and is closed immediately after resuming.
            let resumed = unsafe { ResumeThread(thread) };
            let resume_error = (resumed == u32::MAX).then(io::Error::last_os_error);
            let _ = unsafe { CloseHandle(thread) };
            if let Some(source) = resume_error {
                return Err(SupervisionError::PlatformOperation {
                    operation: "resume the contained command",
                    source,
                });
            }
            return Ok(());
        }
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        if unsafe { Thread32Next(snapshot, &raw mut entry) } == 0 {
            break;
        }
    }
    Err(SupervisionError::PlatformOperation {
        operation: "locate the suspended command's primary thread",
        source: io::Error::new(io::ErrorKind::NotFound, "process thread was absent"),
    })
}

#[cfg(windows)]
fn forward_windows_control(child: &Child) {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
    // CREATE_NEW_PROCESS_GROUP makes the child's PID its console group ID.
    // Some non-console commands reject the event; the grace-period Job Object
    // termination remains authoritative in that case.
    let _ = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
}

/// The write end is held only by the supervising process. A tiny watchdog
/// created in the command's pre-exec child blocks on the read end. Normal
/// completion, an unwind, or uncatchable supervisor death all close this
/// descriptor and make the watchdog kill the command's complete process group.
#[cfg(unix)]
pub(crate) struct ParentDeathGuard {
    _writer: OwnedFd,
}

#[cfg(unix)]
fn parent_death_pipe() -> Result<(OwnedFd, OwnedFd), SupervisionError> {
    let mut descriptors = [-1_i32; 2];
    // SAFETY: `descriptors` is a live two-element output buffer for pipe(2).
    if crate::fault::libc("parent-death-pipe", libc::EMFILE, || unsafe {
        libc::pipe(descriptors.as_mut_ptr())
    }) != 0
    {
        return Err(SupervisionError::PlatformOperation {
            operation: "create parent-death supervision pipe",
            source: io::Error::last_os_error(),
        });
    }
    // SAFETY: pipe(2) returned two newly owned descriptors.
    let read = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
    // SAFETY: same as above for the write end.
    let write = unsafe { OwnedFd::from_raw_fd(descriptors[1]) };
    for descriptor in [read.as_raw_fd(), write.as_raw_fd()] {
        // SAFETY: the descriptor is live and F_SETFD accepts FD_CLOEXEC.
        if crate::fault::libc("parent-death-cloexec", libc::EBADF, || unsafe {
            libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC)
        }) != 0
        {
            return Err(SupervisionError::PlatformOperation {
                operation: "protect parent-death supervision pipe across exec",
                source: io::Error::last_os_error(),
            });
        }
    }
    Ok((read, write))
}

/// What a command's pre-exec step reports when its watchdog ended before
/// saying it was ready.
#[cfg(unix)]
const WATCHDOG_ENDED: i32 = libc::ECHILD;

#[cfg(unix)]
pub(crate) fn spawn_contained(
    command: &mut Command,
    program: &OsString,
    watchdog_program: Option<&Path>,
) -> Result<(Child, Option<ParentDeathGuard>), SupervisionError> {
    let Some(watchdog_program) = watchdog_program else {
        command.process_group(0);
        let child = command.launch().map_err(|source| SupervisionError::Spawn {
            program: program.clone(),
            source,
        })?;
        return Ok((child, None));
    };
    let (read, write) = parent_death_pipe()?;
    let read_descriptor = read.as_raw_fd();
    let write_descriptor = write.as_raw_fd();
    let watchdog_program = std::ffi::CString::new(watchdog_program.as_os_str().as_bytes())
        .expect("a path the system resolved holds no NUL byte");
    let watchdog_argument =
        std::ffi::CString::new("__watch-process-group").expect("static CString");
    crate::fault::prepare();
    // SAFETY: this closure calls only async-signal-safe syscalls between fork
    // and exec. The forked watchdog immediately execs the already-loaded
    // Supercov binary; it never returns to Rust or touches an inherited lock.
    unsafe {
        command.pre_exec(move || {
            if crate::fault::libc("command-setpgid", libc::EPERM, || libc::setpgid(0, 0)) != 0 {
                return Err(io::Error::last_os_error());
            }
            let _ = libc::close(write_descriptor);
            // The readiness pipe is made here, so that only the command and
            // its watchdog hold it: a watchdog that ends without saying it
            // is ready ends the pipe, where one this process also held would
            // keep the command waiting for good.
            let mut ready_descriptors = [-1_i32; 2];
            if crate::fault::libc("ready-pipe", libc::EMFILE, || {
                libc::pipe(ready_descriptors.as_mut_ptr())
            }) != 0
            {
                return Err(io::Error::last_os_error());
            }
            let [ready_read_descriptor, ready_write_descriptor] = ready_descriptors;
            let watchdog = crate::fault::libc("watchdog-fork", libc::EAGAIN, || libc::fork());
            if watchdog < 0 {
                return Err(io::Error::last_os_error());
            }
            if watchdog == 0 {
                let _ = libc::close(ready_read_descriptor);
                if crate::fault::libc("watchdog-dup-input", libc::EBADF, || {
                    libc::dup2(read_descriptor, 0)
                }) < 0
                    || crate::fault::libc("watchdog-dup-ready", libc::EBADF, || {
                        libc::dup2(ready_write_descriptor, 3)
                    }) < 0
                {
                    libc::_exit(125);
                }
                // The pipes were made while 0 to 2 were open, so neither is
                // 0; one may be 3, now the readiness pipe's copy.
                for descriptor in [read_descriptor, ready_write_descriptor, 1, 2] {
                    if descriptor != 3 {
                        let _ = libc::close(descriptor);
                    }
                }
                let arguments = [
                    watchdog_program.as_ptr(),
                    watchdog_argument.as_ptr(),
                    std::ptr::null(),
                ];
                // Returns only when the watchdog could not be started.
                crate::fault::libc("watchdog-exec", libc::ENOENT, || {
                    libc::execv(watchdog_program.as_ptr(), arguments.as_ptr())
                });
                libc::_exit(125);
            }
            let _ = libc::close(read_descriptor);
            let _ = libc::close(ready_write_descriptor);
            let mut ready = 0_u8;
            loop {
                let received = crate::fault::libc("ready-read", libc::EINTR, || {
                    libc::read(ready_read_descriptor, (&raw mut ready).cast(), 1)
                });
                if received == 1 && ready == 1 {
                    break;
                }
                if received < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                // Only an errno crosses back to the parent, and none of the
                // calls above or exec sets this one: the parent names it.
                return Err(io::Error::from_raw_os_error(WATCHDOG_ENDED));
            }
            let _ = libc::close(ready_read_descriptor);
            Ok(())
        });
    }
    // fault-site: process-supervision.spawn-contained
    let child = command.launch().map_err(|source| {
        if source.raw_os_error() == Some(WATCHDOG_ENDED) {
            SupervisionError::PlatformOperation {
                operation: "start the watchdog that stops the command if Supercov is killed",
                source: io::Error::other("it ended before the command started"),
            }
        } else {
            SupervisionError::Spawn {
                program: program.clone(),
                source,
            }
        }
    })?;
    drop(read);
    Ok((child, Some(ParentDeathGuard { _writer: write })))
}

#[cfg(unix)]
pub fn watch_parent_process_group() -> io::Result<()> {
    // The target waits for our readiness byte, so its PID remains both our
    // parent PID and the process-group ID until containment is armed.
    let process_group = crate::fault::or("watchdog-orphaned", || 1, || unsafe { libc::getppid() });
    if process_group <= 1 {
        return Err(io::Error::other(
            "parent-death watchdog has no target process",
        ));
    }
    // SAFETY: the watchdog is a non-leader child in the target's process group.
    if crate::fault::libc("watchdog-setsid", libc::EPERM, || unsafe { libc::setsid() }) < 0 {
        return Err(io::Error::last_os_error());
    }
    let descriptor_root =
        if crate::fault::or("proc-fd", || false, || Path::new("/proc/self/fd").is_dir()) {
            Path::new("/proc/self/fd")
        } else {
            Path::new("/dev/fd")
        };
    // fault-site: process-supervision.watch-parent-process-group
    let descriptors = crate::fault_fs::read_dir(descriptor_root)?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<i32>().ok())
        .filter(|descriptor| !matches!(*descriptor, 0 | 3))
        .collect::<Vec<_>>();
    descriptors.into_iter().for_each(|descriptor| {
        // SAFETY: closing a descriptor that the directory iterator already
        // released, or one concurrently absent, is harmless.
        let _ = unsafe { libc::close(descriptor) };
    });
    let ready = [1_u8];
    // SAFETY: pre-exec mapped the private readiness pipe to descriptor 3.
    if unsafe { libc::write(3, ready.as_ptr().cast(), ready.len()) } != 1 {
        return Err(io::Error::last_os_error());
    }
    let _ = unsafe { libc::close(3) };
    let mut buffer = [0_u8; 1];
    loop {
        // The supervisor never writes. EOF means normal supervisor teardown,
        // unwind, or uncatchable process death.
        let read = crate::fault::libc("watchdog-read", libc::EINTR, || unsafe {
            libc::read(0, buffer.as_mut_ptr().cast(), buffer.len())
        });
        if read == 0 {
            break;
        }
        if read < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
    }
    let _ = unsafe { libc::kill(-process_group, libc::SIGKILL) };
    Ok(())
}

#[cfg(not(unix))]
pub fn watch_parent_process_group() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the POSIX parent-death watchdog is unavailable",
    ))
}

/// The terminal, lent to a command that reads the keyboard.
///
/// A command runs in a process group of its own, so that all of it can be
/// ended, and the terminal belongs to Supercov's group: a read of the
/// keyboard (a debugger at a breakpoint, a watch mode, a question) stops the
/// command where it stands, as it stops a job a shell put in the background.
/// When that happens the command's group is given the terminal and
/// continued. Until then Ctrl-C reaches Supercov as it always has; after, it
/// reaches the command, which is what someone at a debugger means by it.
#[cfg(unix)]
#[derive(Default)]
struct Keyboard {
    terminal: Option<fs::File>,
    lent: bool,
}

#[cfg(unix)]
impl Keyboard {
    /// The signal the command stopped on, if it has stopped since last asked.
    fn stopped(child: &Child) -> Option<i32> {
        // SAFETY: `info` is plain data the call fills in. Asking for stops
        // alone leaves the command's exit for `try_wait` to collect.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WSTOPPED | libc::WNOHANG,
            ) != 0
                || info.si_code != libc::CLD_STOPPED
            {
                return None;
            }
            Some(info.si_status())
        }
    }

    /// Makes `group` the one the terminal's keys and signals go to. False
    /// when there is no terminal or it is not this process's to give.
    fn give(&mut self, group: libc::pid_t, ours_to_give: bool) -> bool {
        use std::os::fd::AsRawFd;
        if self.terminal.is_none() {
            // fault-site: process-supervision.give
            self.terminal = crate::fault_fs::open_with(
                fs::OpenOptions::new().read(true).write(true),
                "/dev/tty",
            )
            .ok();
        }
        let Some(terminal) = &self.terminal else {
            return false;
        };
        // SAFETY: plain calls on a descriptor this process owns. Setting the
        // group from one that is not the terminal's stops the caller unless
        // the signal that would do it is held back for the moment.
        unsafe {
            if ours_to_give && libc::tcgetpgrp(terminal.as_raw_fd()) != libc::getpgrp() {
                return false;
            }
            let mut held: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut held);
            libc::sigaddset(&mut held, libc::SIGTTOU);
            libc::pthread_sigmask(libc::SIG_BLOCK, &held, &mut before);
            let given = libc::tcsetpgrp(terminal.as_raw_fd(), group) == 0;
            libc::pthread_sigmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
            given
        }
    }

    /// The command stopped on `signal`. Returns whether it was continued.
    fn command_stopped(&mut self, child: &mut Child, signal: i32) -> bool {
        let group = child.id() as libc::pid_t;
        match signal {
            libc::SIGTTIN | libc::SIGTTOU if !self.lent => {
                if !self.give(group, true) {
                    // Supercov is itself in the background: the command
                    // waits for the terminal as Supercov would.
                    return false;
                }
                self.lent = true;
            }
            // Ctrl-Z, with the terminal lent: it stopped the command and
            // not Supercov, and the shell is waiting on Supercov. Stop too,
            // and lend the terminal again when the shell continues us.
            libc::SIGTSTP if self.lent => {
                self.take_back();
                // SAFETY: stops this process until it is continued.
                unsafe { libc::raise(libc::SIGSTOP) };
                self.lent = self.give(group, true);
            }
            _ => return false,
        }
        signal_process_group(child, libc::SIGCONT);
        true
    }

    fn take_back(&mut self) {
        if std::mem::take(&mut self.lent) {
            // SAFETY: reads this process's own group.
            let ours = unsafe { libc::getpgrp() };
            self.give(ours, false);
        }
    }
}

#[cfg(unix)]
impl Drop for Keyboard {
    fn drop(&mut self) {
        self.take_back();
    }
}

#[cfg(unix)]
fn signal_process_group(child: &mut Child, signal: i32) {
    let pid = child.id() as i32;
    // SAFETY: `kill` is async-signal-safe and receives a process-group ID
    // created for this child before exec. Failure can mean the child exited
    // between `try_wait` and this call, so it is intentionally non-fatal.
    let group_result = unsafe { libc::kill(-pid, signal) };
    if group_result != 0 {
        // SAFETY: same rationale, with the child PID as a last-resort target.
        let _ = unsafe { libc::kill(pid, signal) };
    }
}

/// The process groups of the command's descendants other than its own (and
/// this process's). A process that left the command's group outlives a
/// signal to that group: Playwright starts its web server detached, in a
/// group of its own, and stops it only as it ends itself, so a command
/// ended before it could left the server running, its port taken for the
/// next pass ("is already used").
#[cfg(unix)]
fn detached_groups(child: &Child) -> std::collections::BTreeSet<i32> {
    groups_apart(&descendant_process_tree(child.id()), child.id() as i32)
}

/// The process groups of `processes` other than `own` and this process's
/// own (which a signal must never reach): a process gone since the list
/// was read has no group, and is left out.
#[cfg(unix)]
fn groups_apart(processes: &[ProcessSnapshot], own: i32) -> std::collections::BTreeSet<i32> {
    // SAFETY: neither call takes a pointer; `getpgid` of a process that is
    // gone fails (-1).
    let ours = unsafe { libc::getpgrp() };
    processes
        .iter()
        .map(|process| unsafe { libc::getpgid(process.pid as i32) })
        .filter(|group| *group > 0 && *group != own && *group != ours)
        .collect()
}

/// How the names of the variables begin that tell whose a process is.
#[cfg(unix)]
pub(crate) const MARKER: &str = "SUPERCOV_SUPERVISED_";

/// A variable name for one supervised command: every process it starts
/// inherits it, so they are found wherever their parents left them. Named
/// apart for each command and each Supercov, so the commands of a run
/// Supercov's own tests start keep the outer run's marker beside theirs.
#[cfg(unix)]
pub(crate) fn supervision_marker() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{MARKER}{}_{next}", std::process::id())
}

/// The marker of a command that Swift's tools are run by. SwiftPM keeps what
/// it read of a package for the environment it read it in, and reads all of it
/// again where one variable is another: so it is that of the copy, which one
/// command at a time runs in.
#[cfg(unix)]
fn steady_marker(spec: &CommandSpec) -> Option<String> {
    let copy = spec.cwd.as_os_str();
    let environment = spec.environment.iter().flatten();
    let mut copies = environment.filter(|(name, _)| name == crate::swift_tools::COPY_VARIABLE);
    copies.find(|(_, of)| of == copy)?;
    let of = crate::swift_build::digest(copy.as_encoded_bytes());
    Some(format!("{MARKER}{of}"))
}

/// The live processes started with `marker` in their environment, with the
/// process group each is in now.
#[cfg(unix)]
fn marked_processes(marker: &str) -> Vec<(i32, i32)> {
    processes_with(|environment| value_in(environment, marker).is_some())
}

/// What `environment` sets `name` to.
#[cfg(unix)]
pub(crate) fn value_in<'a>(environment: &'a [OsString], name: &str) -> Option<&'a [u8]> {
    let mut values = environment.iter().filter_map(|variable| {
        let value = variable.as_encoded_bytes().strip_prefix(name.as_bytes());
        value.and_then(|value| value.strip_prefix(b"="))
    });
    values.next()
}

/// The live processes started with an environment that is `theirs` (a
/// zombie has ended: only its parent's wait is left of it), with the
/// process group each is in now.
#[cfg(unix)]
pub(crate) fn processes_with(theirs: impl Fn(&[OsString]) -> bool) -> Vec<(i32, i32)> {
    use sysinfo::{ProcessRefreshKind, ProcessStatus, RefreshKind, System, UpdateKind};
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_processes(ProcessRefreshKind::nothing().with_environ(UpdateKind::Always)),
    );
    system
        .processes()
        .iter()
        .filter(|(_, process)| {
            process.status() != ProcessStatus::Zombie && theirs(process.environ())
        })
        // SAFETY: `getpgid` takes no pointer; of a process gone since the
        // list was read it fails (-1), and the process is left out.
        .map(|(pid, _)| {
            (pid.as_u32() as i32, unsafe {
                libc::getpgid(pid.as_u32() as i32)
            })
        })
        .filter(|(_, group)| *group > 0)
        .collect()
}

/// Ends what is left of a command told to end that has ended: every
/// process started with `marker` in its environment, in whatever group it
/// is in by now, and `groups`, the groups apart from the command already
/// told. A group not told yet is sent `signal` as it is found; a process
/// that moves to a group of its own after a look is found at the next.
/// Whatever is left at `deadline` is ended with SIGKILL. A command that
/// ended at once on its signal returned before them: a stopped Playwright
/// pass's web server, whose process handles the signal (Supercov's own
/// runtime in it writes what it measured first), outlived the pass on a
/// loaded machine, and the next pass found its port "already used"; a
/// server started as the command ended, still in the command's group at
/// one look and in its own the moment after, outlived it too.
#[cfg(unix)]
fn end_marked(
    marker: &str,
    own: i32,
    mut groups: std::collections::BTreeSet<i32>,
    signal: i32,
    deadline: Instant,
) {
    // SAFETY: neither call takes a pointer. Signal 0 sends nothing; it
    // asks whether the group has a member.
    let ours = unsafe { libc::getpgrp() };
    let alive = |group: &i32| unsafe { libc::kill(-*group, 0) } == 0;
    // The command's own group was told as the command was.
    groups.insert(own);
    loop {
        let marked: Vec<(i32, i32)> = marked_processes(marker)
            .into_iter()
            .filter(|(_, group)| *group != ours)
            .collect();
        let fresh = marked
            .iter()
            .map(|(_, group)| *group)
            .filter(|group| !groups.contains(group))
            .collect();
        signal_groups(&fresh, signal);
        groups.extend(fresh);
        if marked.is_empty() && !groups.iter().any(alive) {
            return;
        }
        if Instant::now() >= deadline {
            let left = groups.iter().copied().filter(alive).collect();
            signal_groups(&left, libc::SIGKILL);
            for (pid, _) in marked {
                // SAFETY: as `signal_process_group`; a process gone since
                // is no error.
                let _ = unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            return;
        }
        std::thread::sleep(
            DETACHED_RESCAN_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

/// Sends `signal` to each of `groups`.
#[cfg(unix)]
fn signal_groups(groups: &std::collections::BTreeSet<i32>, signal: i32) {
    for group in groups {
        // SAFETY: as `signal_process_group`; a group gone since is no error.
        let _ = unsafe { libc::kill(-group, signal) };
    }
}

#[cfg(unix)]
fn exit_parts(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    use std::os::unix::process::ExitStatusExt;
    (status.code(), status.signal())
}

#[cfg(not(unix))]
fn exit_parts(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), None)
}

/// One diagnostic line in one write. `writeln!` with arguments writes the
/// pieces between them separately, and the command being supervised shares
/// this stderr: a child printing at the same moment landed inside the timeout
/// line, splitting it where the number goes. A single write of a short line to
/// a pipe cannot be interleaved.
fn write_line(writer: &mut dyn Write, line: &str) -> std::io::Result<()> {
    let mut bytes = String::with_capacity(line.len() + 1);
    bytes.push_str(line);
    bytes.push('\n');
    writer.write_all(bytes.as_bytes())?;
    writer.flush()
}

/// Whether `SUPERCOV_VERBOSE`, or failing it `SUPERCOV_DEBUG`, asks for
/// everything, read through `variable` so tests need not set either.
pub(crate) fn verbose_output(variable: impl Fn(&str) -> Option<String>) -> bool {
    variable("SUPERCOV_VERBOSE")
        .or_else(|| variable("SUPERCOV_DEBUG"))
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes"))
}

/// The command's process tree, all of it when `verbose`, else its first line.
fn write_diagnostic(child: &Child, started: Instant, verbose: bool, writer: &mut dyn Write) {
    let tree = descendant_process_tree(child.id());
    let diagnostic = format_process_diagnostic(child.id(), started.elapsed(), &tree);
    let diagnostic = if verbose {
        diagnostic.as_str()
    } else {
        diagnostic.lines().next().unwrap_or(diagnostic.as_str())
    };
    let _ = writeln!(writer, "{}", diagnostic).and_then(|_| writer.flush());
}

/// The first time after `now` on the schedule that `next` starts, however
/// many intervals have passed.
fn next_interval(next: Instant, now: Instant, interval: Duration) -> Instant {
    let behind = now.duration_since(next).as_nanos() / interval.as_nanos();
    next + interval * u32::try_from(behind + 1).unwrap_or(u32::MAX)
}

fn validate_options(options: SupervisionOptions) -> Result<(), SupervisionError> {
    if options.diagnostic_interval.is_zero() || options.termination_grace.is_zero() {
        return Err(SupervisionError::InvalidMilliseconds {
            name: "process supervision interval".into(),
        });
    }
    if options.timeout.is_some_and(|timeout| timeout.is_zero()) {
        return Err(SupervisionError::InvalidMilliseconds {
            name: "SUPERCOV_COMMAND_TIMEOUT_MS".into(),
        });
    }
    Ok(())
}

/// Whether a command that ended with `status` or of `signal` was ended by
/// Ctrl-C at the keyboard `lent` to it: a run interrupted, unless the run was
/// already interrupted or had timed out.
#[cfg(unix)]
fn interrupted_at_the_keyboard(
    lent: bool,
    interrupted_signal: Option<ForwardedSignal>,
    timed_out: bool,
    status: Option<i32>,
    signal: Option<i32>,
) -> bool {
    lent && interrupted_signal.is_none()
        && !timed_out
        && (signal == Some(libc::SIGINT) || status == Some(128 + libc::SIGINT))
}

#[cfg(unix)]
pub struct ProcessSupervisor {
    signals: SignalFlags,
    watchdog_program: Option<PathBuf>,
    /// The first command's process, where it was started before all else was
    /// ready for it.
    early: std::sync::Mutex<Option<crate::early_start::EarlyStart>>,
    /// The last command's output pipes, when a C or C++ run asks for them.
    pipes: Option<std::sync::Mutex<crate::cpp_streams::Pipes>>,
}

#[cfg(unix)]
impl ProcessSupervisor {
    pub fn new() -> Result<Self, SupervisionError> {
        Ok(Self {
            signals: SignalFlags::install()?,
            watchdog_program: None,
            early: Default::default(),
            pipes: None,
        })
    }

    pub fn new_crash_safe(watchdog_program: &Path) -> Result<Self, SupervisionError> {
        let watchdog_program =
            // fault-site: process-supervision.new-crash-safe
            crate::fault_fs::canonicalize(watchdog_program).map_err(|source| {
                SupervisionError::PlatformOperation {
                    operation: "resolve parent-death watchdog executable",
                    source,
                }
            })?;
        if !crate::fault_fs::metadata(&watchdog_program).is_ok_and(|metadata| metadata.is_file()) {
            return Err(SupervisionError::PlatformOperation {
                operation: "validate parent-death watchdog executable",
                source: io::Error::new(io::ErrorKind::InvalidInput, "expected a regular file"),
            });
        }
        Ok(Self {
            signals: SignalFlags::install()?,
            watchdog_program: Some(watchdog_program),
            early: Default::default(),
            pipes: None,
        })
    }

    /// The C or C++ test command runs last, after any build commands.
    pub(crate) fn recording_pipes(mut self) -> Self {
        self.pipes = Some(Default::default());
        self
    }

    pub(crate) fn into_pipes(self) -> crate::cpp_streams::Pipes {
        self.pipes
            .expect("recording pipes")
            .into_inner()
            .expect("the pipes")
    }

    /// With the process of the first command there will be.
    pub(crate) fn with_early(self, early: Option<crate::early_start::EarlyStart>) -> Self {
        Self {
            early: std::sync::Mutex::new(early),
            ..self
        }
    }

    /// The process of `spec`, with its marker: the variable every process it
    /// starts carries.
    fn start(
        &self,
        spec: &CommandSpec,
    ) -> Result<(Child, Option<ParentDeathGuard>, String, Relays), SupervisionError> {
        let early = self
            .early
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((child, guard, marker)) = early.and_then(|early| early.go_on(spec)) {
            return Ok((child, guard, marker, Relays(Vec::new())));
        }
        let mut command = spec.command()?;
        let marker = steady_marker(spec).unwrap_or_else(supervision_marker);
        command.env(&marker, "1");
        crate::last_resort::tell(&marker);
        let targets = Relays::request(&mut command, spec.console.as_ref());
        let (mut child, guard) = spawn_contained(
            &mut command,
            &spec.program,
            self.watchdog_program.as_deref(),
        )?;
        // This process's ends of a pipe the child was given go with the
        // command; held, the pipe would never end.
        drop(command);
        let mut pipes = self
            .pipes
            .as_ref()
            .map(|last| last.lock().expect("the pipes"));
        let relays = Relays::start(
            &mut child,
            targets,
            spec.console.as_ref(),
            pipes.as_deref_mut(),
        );
        Ok((child, guard, marker, relays))
    }

    pub fn supervise(
        &self,
        spec: &CommandSpec,
        options: SupervisionOptions,
        writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        validate_options(options)?;
        if let Some(signal) = self.signals.received() {
            return Ok(SupervisedResult {
                status: None,
                signal: Some(signal.raw()),
                timed_out: false,
                interrupted_signal: Some(signal),
            });
        }
        let (mut child, _parent_death_guard, marker, relays) = self.start(spec)?;
        let result = self.monitor(&mut child, &marker, options, writer);
        relays.finish();
        result
    }

    /// `marker`: the variable every process the command starts carries.
    fn monitor(
        &self,
        child: &mut Child,
        marker: &str,
        options: SupervisionOptions,
        writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        let started = Instant::now();
        let ended = Ended::watch(child);
        let verbose = verbose_output(|name| std::env::var(name).ok());
        let mut next_diagnostic = started + options.diagnostic_interval;
        let timeout_at = options.timeout.map(|timeout| started + timeout);
        let mut termination: Option<(Instant, Option<ForwardedSignal>)> = None;
        // The groups of the command's descendants that left its own, as
        // the command was told to end and while it ends: they are told too.
        let mut detached = std::collections::BTreeSet::new();
        let mut rescan_at = started;
        let mut timed_out = false;
        let mut interrupted_signal = None;
        let mut keyboard = Keyboard::default();

        loop {
            let status =
                match crate::fault::io("child-wait", io::ErrorKind::Other, || child.try_wait()) {
                    Ok(status) => status,
                    Err(error) => {
                        signal_process_group(child, libc::SIGKILL);
                        let _ = child.wait();
                        return Err(SupervisionError::Wait(error));
                    }
                };
            if let Some(status) = status {
                // A command told to end may end before the groups apart
                // from it that were told too: they still go before this
                // returns, or a web server's port stays taken. So does a
                // group whose parent died as it made it, no descendant of
                // the command any more by the time it was looked for.
                if let Some((terminated_at, signal)) = termination {
                    end_marked(
                        marker,
                        child.id() as i32,
                        std::mem::take(&mut detached),
                        signal.map_or(libc::SIGTERM, ForwardedSignal::raw),
                        terminated_at + options.termination_grace,
                    );
                }
                let (status, signal) = exit_parts(status);
                // With the terminal lent, Ctrl-C went to the command alone.
                // A command it ended is a run that was interrupted, as it
                // is when Supercov is the one told.
                if interrupted_at_the_keyboard(
                    keyboard.lent,
                    interrupted_signal,
                    timed_out,
                    status,
                    signal,
                ) {
                    interrupted_signal = Some(ForwardedSignal::Sigint);
                }
                keyboard.take_back();
                return Ok(SupervisedResult {
                    status,
                    signal,
                    timed_out,
                    interrupted_signal,
                });
            }
            if termination.is_none()
                && let Some(signal) = Keyboard::stopped(child)
            {
                keyboard.command_stopped(child, signal);
            }
            let now = Instant::now();
            if termination.is_none()
                && let Some(signal) = self.signals.received()
            {
                interrupted_signal = Some(signal);
                detached = detached_groups(child);
                signal_process_group(child, signal.raw());
                signal_groups(&detached, signal.raw());
                termination = Some((now, Some(signal)));
            }
            if termination.is_none() && timeout_at.is_some_and(|deadline| now >= deadline) {
                timed_out = true;
                let _ = write_line(
                    writer,
                    &format!(
                        "[supercov] command exceeded SUPERCOV_COMMAND_TIMEOUT_MS={}; terminating process group",
                        options.timeout.expect("timeout deadline").as_millis()
                    ),
                );
                detached = detached_groups(child);
                signal_process_group(child, libc::SIGTERM);
                signal_groups(&detached, libc::SIGTERM);
                termination = Some((now, None));
                write_diagnostic(child, started, verbose, writer);
            }
            if now >= next_diagnostic && !timed_out {
                write_diagnostic(child, started, verbose, writer);
                next_diagnostic = next_interval(next_diagnostic, now, options.diagnostic_interval);
            }
            // A descendant that outlives the signal (a test runner that
            // handles it) may start a process group after it: a web server
            // its runner starts all the same is told as well, or SIGKILL
            // would end the runner and leave the server on its port.
            if let Some((_, signal)) = termination
                && now >= rescan_at
            {
                rescan_at = now + DETACHED_RESCAN_INTERVAL;
                let fresh = detached_groups(child)
                    .into_iter()
                    .filter(|group| !detached.contains(group))
                    .collect();
                signal_groups(&fresh, signal.map_or(libc::SIGTERM, ForwardedSignal::raw));
                detached.extend(fresh);
            }
            if termination.is_some_and(|(terminated_at, _)| {
                now.duration_since(terminated_at) >= options.termination_grace
            }) {
                // Nothing outlives SIGKILL, and the command leads the group
                // it is sent to: wait for it to go, and the next pass returns
                // how it ended. A group made since the last look goes too.
                detached.extend(detached_groups(child));
                signal_process_group(child, libc::SIGKILL);
                signal_groups(&detached, libc::SIGKILL);
                let _ = child.wait();
                continue;
            }
            ended.wait(child, POLL_INTERVAL);
        }
    }
}

#[cfg(windows)]
pub struct ProcessSupervisor {
    signals: SignalFlags,
    job: JobHandle,
}

#[cfg(windows)]
impl ProcessSupervisor {
    pub fn new() -> Result<Self, SupervisionError> {
        Ok(Self {
            signals: SignalFlags::install()?,
            job: JobHandle::new()?,
        })
    }

    /// The process that made a pipe is known on Windows.
    pub(crate) fn recording_pipes(self) -> Self {
        self
    }

    pub(crate) fn into_pipes(self) -> crate::cpp_streams::Pipes {
        crate::cpp_streams::Pipes::default()
    }

    /// No command starts early here.
    pub(crate) fn with_early(self, _: Option<crate::early_start::EarlyStart>) -> Self {
        self
    }

    pub fn new_crash_safe(_watchdog_program: &Path) -> Result<Self, SupervisionError> {
        Self::new()
    }

    pub fn supervise(
        &self,
        spec: &CommandSpec,
        options: SupervisionOptions,
        writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        validate_options(options)?;
        if let Some(signal) = self.signals.received() {
            return Ok(SupervisedResult {
                status: None,
                signal: None,
                timed_out: false,
                interrupted_signal: Some(signal),
            });
        }
        let mut command = spec.command()?;
        let targets = Relays::request(&mut command, spec.console.as_ref());
        let mut child = command.launch().map_err(|source| SupervisionError::Spawn {
            program: spec.program.clone(),
            source,
        })?;
        if let Err(error) = self.job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        if let Err(error) = resume_suspended_process(child.id()) {
            self.job.terminate();
            let _ = child.wait();
            return Err(error);
        }
        // This process's ends of a pipe the child was given go with the
        // command; held, the pipe would never end.
        drop(command);
        let relays = Relays::start(&mut child, targets, spec.console.as_ref(), None);
        let result = self.monitor(&mut child, options, writer);
        relays.finish();
        result
    }

    fn monitor(
        &self,
        child: &mut Child,
        options: SupervisionOptions,
        writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        let started = Instant::now();
        let ended = Ended::watch(child);
        let verbose = verbose_output(|name| std::env::var(name).ok());
        let mut next_diagnostic = started + options.diagnostic_interval;
        let timeout_at = options.timeout.map(|timeout| started + timeout);
        let mut termination: Option<Instant> = None;
        let mut timed_out = false;
        let mut interrupted_signal = None;
        let mut escalated = false;

        loop {
            let status =
                match crate::fault::io("child-wait", io::ErrorKind::Other, || child.try_wait()) {
                    Ok(status) => status,
                    Err(error) => {
                        self.job.terminate();
                        let _ = child.wait();
                        return Err(SupervisionError::Wait(error));
                    }
                };
            if let Some(status) = status {
                let (status, signal) = exit_parts(status);
                return Ok(SupervisedResult {
                    status,
                    signal,
                    timed_out,
                    interrupted_signal,
                });
            }
            let now = Instant::now();
            if termination.is_none()
                && let Some(signal) = self.signals.received()
            {
                interrupted_signal = Some(signal);
                forward_windows_control(child);
                termination = Some(now);
            }
            if termination.is_none() && timeout_at.is_some_and(|deadline| now >= deadline) {
                timed_out = true;
                let _ = write_line(
                    writer,
                    &format!(
                        "[supercov] command exceeded SUPERCOV_COMMAND_TIMEOUT_MS={}; terminating process group",
                        options.timeout.expect("timeout deadline").as_millis()
                    ),
                );
                forward_windows_control(child);
                termination = Some(now);
                write_diagnostic(child, started, verbose, writer);
            }
            if now >= next_diagnostic && !timed_out {
                write_diagnostic(child, started, verbose, writer);
                next_diagnostic = next_interval(next_diagnostic, now, options.diagnostic_interval);
            }
            if !escalated
                && termination.is_some_and(|terminated_at| {
                    now.duration_since(terminated_at) >= options.termination_grace
                })
            {
                self.job.terminate();
                escalated = true;
            }
            ended.wait(child, POLL_INTERVAL);
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub struct ProcessSupervisor;

#[cfg(not(any(unix, windows)))]
impl ProcessSupervisor {
    pub fn new() -> Result<Self, SupervisionError> {
        Err(SupervisionError::UnsupportedPlatform(
            "this target has no process-tree containment implementation",
        ))
    }

    pub fn new_crash_safe(_watchdog_program: &Path) -> Result<Self, SupervisionError> {
        Self::new()
    }

    pub fn supervise(
        &self,
        _spec: &CommandSpec,
        _options: SupervisionOptions,
        _writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        Err(SupervisionError::UnsupportedPlatform(
            "this target has no process-tree containment implementation",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn supervise_command(
        spec: &CommandSpec,
        options: SupervisionOptions,
        writer: &mut dyn Write,
    ) -> Result<SupervisedResult, SupervisionError> {
        ProcessSupervisor::new()?.supervise(spec, options, writer)
    }

    /// Each setting is read, and refused by name where it is no positive
    /// number of milliseconds.
    #[test]
    fn supervision_settings_are_read_or_refused_by_name() {
        let options = SupervisionOptions::from_variables(|name| {
            (name == "SUPERCOV_COMMAND_TIMEOUT_MS").then(|| "70".to_owned())
        })
        .unwrap();
        assert_eq!(options.timeout, Some(Duration::from_millis(70)));
        for refused in [
            "SUPERCOV_DIAGNOSTIC_INTERVAL_MS",
            "SUPERCOV_COMMAND_TIMEOUT_MS",
        ] {
            let error = SupervisionOptions::from_variables(|name| {
                (name == refused).then(|| "soon".to_owned())
            })
            .unwrap_err();
            assert!(error.to_string().contains(refused), "{error}");
        }
    }

    #[test]
    fn the_next_diagnostic_is_the_first_on_its_schedule_after_now() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        assert_eq!(next_interval(start, start, second), start + second);
        assert_eq!(
            next_interval(start, start + Duration::from_millis(2500), second),
            start + 3 * second
        );
    }

    /// Somewhere a relay can write that the test can read afterwards.
    #[derive(Clone, Default)]
    struct Kept(std::sync::Arc<Mutex<Vec<u8>>>);

    impl Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A writer whose reader has gone.
    struct Gone;

    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Reads that are interrupted once, then give what they hold, then fail.
    struct Uneven {
        steps: Vec<io::Result<Vec<u8>>>,
    }

    impl Read for Uneven {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.steps.is_empty() {
                return Ok(0);
            }
            let bytes = self.steps.remove(0)?;
            buffer[..bytes.len()].copy_from_slice(&bytes);
            Ok(bytes.len())
        }
    }

    fn relayed(pipe: impl Read + Send + 'static) -> Vec<u8> {
        let kept = Kept::default();
        relay(pipe, kept.clone(), ConsoleNames::default())
            .recv_timeout(Duration::from_secs(10))
            .expect("the relay ends with its input");
        kept.0.lock().unwrap().clone()
    }

    /// A line longer than the limit, bytes that are not text, an interrupted
    /// read and a failed one all pass on what was written; a reader that
    /// has gone ends the relay.
    #[test]
    fn the_relay_passes_on_long_lines_raw_bytes_and_uneven_reads() {
        let long = [vec![b'a'; RELAY_LINE_LIMIT * 2], b"\nend".to_vec()].concat();
        assert_eq!(relayed(io::Cursor::new(long.clone())), long);
        let raw = b"\xff\xfe\nnext\n".to_vec();
        assert_eq!(relayed(io::Cursor::new(raw.clone())), raw);
        let uneven = Uneven {
            steps: vec![
                Err(io::ErrorKind::Interrupted.into()),
                Ok(b"one\ntw".to_vec()),
                Err(io::ErrorKind::Other.into()),
                Ok(b"never\n".to_vec()),
            ],
        };
        assert_eq!(relayed(uneven), b"one\ntw");
        for input in [
            b"line\n".to_vec(),
            b"\xff\n".to_vec(),
            vec![b'a'; RELAY_LINE_LIMIT * 2],
        ] {
            relay(io::Cursor::new(input), Gone, ConsoleNames::default())
                .recv_timeout(Duration::from_secs(10))
                .expect("a relay with no reader ends");
        }
    }

    #[test]
    fn what_a_command_prints_names_the_project() {
        // Go names a file in a compile error from where it runs, Maven and
        // Gradle end a failed run with the address of a report, and each
        // named Supercov's copy.
        let names = ConsoleNames {
            places: vec![(
                "/home/me/shop/.supercov/workspaces/workspace/shop".into(),
                "/home/me/shop".into(),
            )],
            up_to_the_project: Some("../../../../".into()),
            heard: None,
        };
        let printed = "# example.com/shop [example.com/shop.test]\n../../../../crypto.go:4:15: undefined: undefinedThing\n../../../../pkg/inner/inner.go:4:9: cannot use s\n\tat ../../../../../elsewhere.go:1 and a/../../../../b.go\n[ERROR] Please refer to /home/me/shop/.supercov/workspaces/workspace/shop/target/surefire-reports for the individual test results.\nlast line, with no end";
        let kept = Kept::default();
        let ended = relay(
            io::Cursor::new(printed.as_bytes().to_vec()),
            kept.clone(),
            names,
        );
        ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the relay ends with its input");
        assert_eq!(
            String::from_utf8(kept.0.lock().unwrap().clone()).unwrap(),
            "# example.com/shop [example.com/shop.test]\n./crypto.go:4:15: undefined: undefinedThing\npkg/inner/inner.go:4:9: cannot use s\n\tat ../../../../../elsewhere.go:1 and a/../../../../b.go\n[ERROR] Please refer to /home/me/shop/target/surefire-reports for the individual test results.\nlast line, with no end"
        );
    }

    /// What a command writes to a terminal that is not text is passed on as
    /// it is; once the user's terminal has gone, the relay stops passing
    /// anything on, text or not, and ends with the command.
    #[cfg(unix)]
    #[test]
    fn a_terminal_relay_passes_bytes_on_and_stops_when_the_terminal_goes() {
        use std::os::fd::{AsRawFd, FromRawFd};
        let relayed = |script: &str, gone: bool| {
            let (mut screen, mut users) = (-1, -1);
            // SAFETY: the two descriptors are owned by nothing else.
            let (mut screen, users) = unsafe {
                assert_eq!(
                    libc::openpty(
                        &mut screen,
                        &mut users,
                        std::ptr::null_mut(),
                        std::ptr::null_mut::<libc::termios>(),
                        std::ptr::null_mut::<libc::winsize>(),
                    ),
                    0
                );
                (
                    std::fs::File::from_raw_fd(screen),
                    std::fs::File::from_raw_fd(users),
                )
            };
            let (terminal, theirs) = Terminal::like(users).expect("a terminal like the user's");
            if gone {
                drop(std::mem::replace(
                    &mut screen,
                    std::fs::File::open("/dev/null").unwrap(),
                ));
            }
            let mut command = Command::new("sh");
            command
                .args(["-c", script])
                .stdin(Stdio::null())
                .stdout(theirs.try_clone().unwrap())
                .stderr(theirs);
            let mut child = command.spawn().unwrap();
            drop(command);
            let ended = relay_terminal(terminal, ConsoleNames::default());
            child.wait().unwrap();
            ended
                .recv_timeout(Duration::from_secs(10))
                .expect("the relay ends when the command has gone");
            // SAFETY: a flag on a descriptor this test owns.
            unsafe {
                let flags = libc::fcntl(screen.as_raw_fd(), libc::F_GETFL);
                libc::fcntl(screen.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            let mut shown = Vec::new();
            let mut buffer = [0_u8; 4096];
            while let Ok(read) = screen.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                shown.extend_from_slice(&buffer[..read]);
            }
            shown
        };
        assert_eq!(relayed("printf 'a\\377b\\n'", false), b"a\xffb\r\n");
        for script in ["printf 'text\\n'", "printf '\\377\\n'"] {
            assert!(relayed(script, true).is_empty(), "{script}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_command_on_a_terminal_still_writes_to_one_and_names_the_project() {
        use std::os::fd::{AsRawFd, FromRawFd};
        // The user's terminal: what is written to `users` shows at `screen`.
        let (mut screen, mut users) = (-1, -1);
        // SAFETY: the two descriptors are owned by nothing else.
        let (mut screen, users) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut screen,
                    &mut users,
                    std::ptr::null_mut(),
                    std::ptr::null_mut::<libc::termios>(),
                    std::ptr::null_mut::<libc::winsize>(),
                ),
                0
            );
            let size = libc::winsize {
                ws_row: 40,
                ws_col: 132,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            libc::ioctl(users, libc::TIOCSWINSZ, &size);
            (
                std::fs::File::from_raw_fd(screen),
                std::fs::File::from_raw_fd(users),
            )
        };
        let (terminal, theirs) = Terminal::like(users).expect("a terminal like the user's");
        let names = ConsoleNames {
            places: vec![(
                "/home/me/shop/.supercov/workspaces/workspace/shop".into(),
                "/home/me/shop".into(),
            )],
            up_to_the_project: None,
            heard: None,
        };
        // A line whose name comes in two writes, the terminal's width as the
        // command reads it, and a question that has no end of line.
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "test -t 1 && printf 'a terminal %s wide\\n' \"$(stty size <&2 | cut -d' ' -f2)\"; printf 'see /home/me/shop/.supercov/work'; printf 'spaces/workspace/shop/target/report\\n'; printf 'Install? '",
            ])
            .stdin(Stdio::null())
            .stdout(theirs.try_clone().unwrap())
            .stderr(theirs);
        let mut child = command.spawn().unwrap();
        drop(command);
        let ended = relay_terminal(terminal, names);
        assert!(child.wait().unwrap().success());
        ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the relay ends when the command has gone");
        // SAFETY: a flag on a descriptor this test owns.
        unsafe {
            let flags = libc::fcntl(screen.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(screen.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let mut shown = Vec::new();
        let mut buffer = [0_u8; 4096];
        while let Ok(read) = screen.read(&mut buffer) {
            if read == 0 {
                break;
            }
            shown.extend_from_slice(&buffer[..read]);
        }
        // The user's terminal ends each line itself, once.
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "a terminal 132 wide\r\nsee /home/me/shop/target/report\r\nInstall? "
        );
    }

    fn scratch_directory(label: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "supercov-{label}-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        root
    }

    /// What a launcher that may have lost a test command's `--` asks before
    /// it takes an unknown first word for that command: only something the
    /// host could start is one.
    #[cfg(not(windows))]
    #[test]
    fn a_program_is_an_executable_file_on_path_or_at_a_path() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch_directory("is-program");
        std::fs::create_dir(root.join("bin")).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        for (name, mode) in [
            ("bin/tool", 0o755),
            ("bin/data", 0o644),
            ("sub/run.sh", 0o700),
            ("local", 0o755),
        ] {
            std::fs::write(root.join(name), "").unwrap();
            std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(mode))
                .unwrap();
        }
        let path =
            || Some(std::env::join_paths([root.join("elsewhere"), root.join("bin")]).unwrap());
        let is = |program: &str| is_program_with(program, &root, path());
        assert!(is("tool"));
        // Not executable, absent, a directory, or empty: none can be started.
        assert!(!is("data"));
        assert!(!is("missing"));
        assert!(!is("bin"));
        assert!(!is(""));
        // A separator is relative to the working directory, not PATH.
        assert!(is("sub/run.sh"));
        assert!(is("./sub/run.sh"));
        assert!(!is("bin/data"));
        // A directory, however its mode reads, is no program.
        assert!(!is("./sub"));
        assert!(is(&root.join("bin/tool").to_string_lossy()));
        // A bare name is never looked for in the working directory, unless
        // PATH has an empty entry, which stands for it.
        assert!(!is("local"));
        let with_empty = std::env::join_paths([PathBuf::new(), root.join("bin")]).unwrap();
        assert!(is_program_with("local", &root, Some(with_empty)));
        assert!(!is_program_with("tool", &root, None));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_pathext_extension_makes_a_windows_program() {
        let listed = Some(OsString::from(".EXE;.cmd"));
        assert!(has_pathext_extension(
            Path::new(r"C:\bin\node.exe"),
            listed.clone()
        ));
        assert!(has_pathext_extension(
            Path::new(r"C:\bin\npm.CMD"),
            listed.clone()
        ));
        assert!(!has_pathext_extension(
            Path::new(r"C:\work\package.json"),
            listed.clone()
        ));
        assert!(!has_pathext_extension(Path::new(r"C:\bin\tool"), listed));
        // No PATHEXT, or an empty one, is the Windows default list.
        assert!(has_pathext_extension(Path::new("run.bat"), None));
        assert!(has_pathext_extension(
            Path::new("run.com"),
            Some(OsString::new())
        ));
        assert!(!has_pathext_extension(Path::new("run.ps1"), None));
    }

    #[test]
    fn resolves_programs_the_way_the_windows_shell_does() {
        let root = scratch_directory("program-resolution");
        std::fs::create_dir(root.join("sub")).unwrap();
        // `tool.CMD` is the same file as `tool.cmd` where names are
        // case-insensitive and a second file where they are not; either way
        // the default extension list finds it under its own spelling.
        for name in ["tool.cmd", "tool.CMD", "named.exe", "plain", "sub/tool.cmd"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let path = Some(std::env::join_paths([root.join("elsewhere"), root.clone()]).unwrap());
        let pathext = Some(OsString::from(".exe;.cmd"));
        let resolve = |program: &str| {
            resolve_program_with(OsStr::new(program), &root, path.clone(), pathext.clone())
        };

        assert_eq!(resolve("tool"), root.join("tool.cmd").into_os_string());
        assert_eq!(resolve("named"), root.join("named.exe").into_os_string());
        assert_eq!(
            resolve("named.exe"),
            root.join("named.exe").into_os_string()
        );
        // An extensionless file is never chosen: cmd.exe cannot start it either.
        assert_eq!(resolve("plain"), OsString::from("plain"));
        assert_eq!(resolve("missing"), OsString::from("missing"));
        // A separator means relative to the working directory, not PATH.
        assert_eq!(
            resolve("sub/tool"),
            root.join("sub/tool.cmd").into_os_string()
        );
        assert_eq!(
            resolve("./sub/tool"),
            root.join("./sub/tool.cmd").into_os_string()
        );
        let absolute = root.join("named.exe");
        assert_eq!(
            resolve_program_with(
                absolute.as_os_str(),
                Path::new("/nowhere"),
                None,
                pathext.clone()
            ),
            absolute.clone().into_os_string()
        );
        // No PATHEXT at all means the Windows default list.
        assert_eq!(
            resolve_program_with(OsStr::new("tool"), &root, path.clone(), None),
            root.join("tool.CMD").into_os_string()
        );
        // No PATH searches nowhere, and a PATHEXT of no extension tries
        // only the name itself.
        assert_eq!(
            resolve_program_with(OsStr::new("tool"), &root, None, None),
            OsString::from("tool")
        );
        assert_eq!(
            resolve_program_with(
                OsStr::new("named.exe"),
                &root,
                path.clone(),
                Some(";;".into())
            ),
            root.join("named.exe").into_os_string()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn starts_a_batch_shim_found_through_pathext() {
        let root = scratch_directory("batch-shim");
        std::fs::write(root.join("shim.cmd"), "@echo off\r\nexit /b 3\r\n").unwrap();
        let mut environment = vec![
            (OsString::from("Path"), root.clone().into_os_string()),
            (
                OsString::from("PATHEXT"),
                OsString::from(".COM;.EXE;.BAT;.CMD"),
            ),
        ];
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            environment.push((OsString::from("SystemRoot"), system_root));
        }
        let spec = CommandSpec {
            program: "shim".into(),
            arguments: vec!["ignored".into()],
            cwd: std::env::current_dir().unwrap(),
            environment: Some(environment),
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let mut diagnostics = Vec::new();
        let result =
            supervise_command(&spec, SupervisionOptions::default(), &mut diagnostics).unwrap();
        assert_eq!(result.exit_code(), 3);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parses_only_positive_integer_milliseconds() {
        assert_eq!(positive_milliseconds(None, "VALUE").unwrap(), None);
        assert_eq!(
            positive_milliseconds(Some("50"), "VALUE").unwrap(),
            Some(Duration::from_millis(50))
        );
        for value in ["0", "-1", "1.5", "NaN", " 1"] {
            assert!(positive_milliseconds(Some(value), "VALUE").is_err());
        }
    }

    #[test]
    fn diagnostic_format_is_sanitized_and_reference_compatible() {
        let output = format_process_diagnostic(
            20,
            Duration::from_millis(61_000),
            &[ProcessSnapshot {
                pid: 20,
                parent_pid: 10,
                executable: "node".into(),
                state: Some("S".into()),
                cpu_tenths: Some(13),
            }],
        );
        assert_eq!(
            output,
            "[supercov] command still running after 1m01s\n  pid=20 ppid=10 exe=node state=S cpu=1.3s"
        );
        assert!(!output.contains("argv"));
    }

    #[cfg(unix)]
    #[test]
    fn returns_the_child_status_without_a_default_timeout() {
        let root = std::env::current_dir().unwrap();
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec!["-c".into(), "exit 7".into()],
            cwd: root,
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let mut diagnostics = Vec::new();
        let result =
            supervise_command(&spec, SupervisionOptions::default(), &mut diagnostics).unwrap();
        assert_eq!(result.exit_code(), 7);
        assert!(!result.timed_out);
        assert!(diagnostics.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn returns_the_windows_child_status_without_a_default_timeout() {
        let spec = CommandSpec {
            program: "cmd.exe".into(),
            arguments: vec!["/D".into(), "/S".into(), "/C".into(), "exit /b 7".into()],
            cwd: std::env::current_dir().unwrap(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let mut diagnostics = Vec::new();
        let result =
            supervise_command(&spec, SupervisionOptions::default(), &mut diagnostics).unwrap();
        assert_eq!(result.exit_code(), 7);
        assert!(!result.timed_out);
        assert!(diagnostics.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn explicit_timeout_reports_and_returns_124() {
        let root = std::env::current_dir().unwrap();
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec!["-c".into(), "while :; do sleep 1; done".into()],
            cwd: root,
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let mut diagnostics = Vec::new();
        let result = supervise_command(
            &spec,
            SupervisionOptions {
                diagnostic_interval: Duration::from_millis(20),
                timeout: Some(Duration::from_millis(70)),
                termination_grace: Duration::from_millis(50),
            },
            &mut diagnostics,
        )
        .unwrap();
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert_eq!(result.exit_code(), COMMAND_TIMEOUT_EXIT_CODE);
        assert!(result.timed_out);
        assert!(diagnostics.contains("command still running after"));
        assert!(diagnostics.contains("SUPERCOV_COMMAND_TIMEOUT_MS=70"));
    }

    /// A descendant that left the command's process group (a web server
    /// started detached) is ended with the command: told to end as the
    /// command is, it does not outlive it.
    #[cfg(unix)]
    #[test]
    fn a_descendant_in_a_group_of_its_own_ends_with_the_command() {
        let root = std::env::temp_dir().join(format!(
            "supercov-detached-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let pid_file = root.join("pid");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                format!(
                    "perl -e 'setpgrp(0, 0); open(my $f, \">\", \"{}\"); print $f $$; close($f); sleep 30' & while :; do sleep 1; done",
                    pid_file.display()
                )
                .into(),
            ],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let options = SupervisionOptions {
            diagnostic_interval: Duration::from_secs(60),
            timeout: Some(Duration::from_millis(1_500)),
            termination_grace: Duration::from_millis(200),
        };
        let result = supervise_command(&spec, options, &mut Vec::new()).unwrap();
        assert!(result.timed_out);
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        // Gone, or a zombie no one has reaped yet.
        let alive = || {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
            !state.is_empty() && !state.starts_with('Z')
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(), "the detached process {pid} outlived the command");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A command that handles the signal and starts a process group of its
    /// own after it (a test runner that starts its web server all the same)
    /// is ended at the grace's end, and so is the group it started.
    #[cfg(unix)]
    #[test]
    fn a_group_started_after_the_signal_ends_with_the_command() {
        let root = std::env::temp_dir().join(format!(
            "supercov-detached-late-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let pid_file = root.join("pid");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                format!(
                    "trap \"perl -e 'setpgrp(0, 0); \\$SIG{{TERM}} = \\\"IGNORE\\\"; open(my \\$f, \\\">\\\", \\\"{}\\\"); print \\$f \\$\\$; close(\\$f); sleep 30' &\" TERM; while :; do sleep 1; done",
                    pid_file.display()
                )
                .into(),
            ],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let options = SupervisionOptions {
            diagnostic_interval: Duration::from_secs(60),
            timeout: Some(Duration::from_millis(500)),
            termination_grace: Duration::from_millis(1_500),
        };
        let result = supervise_command(&spec, options, &mut Vec::new()).unwrap();
        assert!(result.timed_out);
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        // Gone, or a zombie no one has reaped yet.
        let alive = || {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
            !state.is_empty() && !state.starts_with('Z')
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !alive(),
            "the group {pid} started after the signal outlived the command"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A command that, told to end, starts a process group of its own and
    /// dies at once: Playwright's runner, stopped as it starts its web
    /// server, finishes the `spawn` before the signal's handler runs and dies
    /// by the signal, which skips the exit handler that would end the server.
    /// The server's parent is gone before any look at the command's
    /// descendants finds it, so it is no descendant to find; it carries the
    /// command's marker all the same, and is ended with the command.
    #[cfg(unix)]
    #[test]
    fn a_group_orphaned_as_its_command_ends_is_ended_too() {
        ends_a_group_orphaned_as_its_command_ends("0");
    }

    /// Swift reads its packages again for each environment that is another, so
    /// every run of a copy has the same marker; no other command has it.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_swift_runs_in_has_a_marker_of_its_own() {
        let marker = |cwd: &str, copy: Option<&str>| {
            let copy = copy.map(|copy| (crate::swift_tools::COPY_VARIABLE.into(), copy.into()));
            steady_marker(&CommandSpec {
                program: "swift".into(),
                arguments: Vec::new(),
                cwd: cwd.into(),
                environment: copy.map(|copy| vec![copy]),
                captured_output: None,
                keep_failed_output: false,
                console: None,
            })
        };
        let first = marker("/a", Some("/a")).unwrap();
        assert!(first.starts_with("SUPERCOV_SUPERVISED_"));
        assert_eq!(marker("/a", Some("/a")), Some(first.clone()));
        assert_ne!(marker("/b", Some("/b")), Some(first));
        // What a test starts elsewhere inherits the variable.
        assert_eq!(marker("/b", Some("/a")), None);
        assert_eq!(marker("/a", None), None);
    }

    /// As above, with the orphan still in the command's own group when the
    /// command's end is seen, and in a group of its own only after: a look
    /// once, as the command ended, missed it (Linux CI, now and then).
    #[cfg(unix)]
    #[test]
    fn a_process_that_leaves_the_group_after_its_command_ends_is_ended_too() {
        ends_a_group_orphaned_as_its_command_ends("0.3");
    }

    /// A process left in the command's own group without its marker (it
    /// cleared its environment) and deaf to SIGTERM: nothing is marked, but
    /// the group is not empty, so the command's end waits out the grace and
    /// then kills the group, the process with it.
    #[cfg(unix)]
    #[test]
    fn an_unmarked_process_left_in_the_command_s_group_is_killed_at_the_grace_s_end() {
        let root = scratch_directory("unmarked-left");
        let pid_file = root.join("pid");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                r#"trap 'exit 0' TERM
for name in $(env | sed -n 's/^\(SUPERCOV_SUPERVISED_[^=]*\)=.*/\1/p'); do unset "$name"; done
perl -e '$SIG{TERM} = "IGNORE"; open(my $f, ">", "pid") or die $!; print $f $$; close($f); sleep 30' &
wait"#.into(),
            ],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let options = SupervisionOptions {
            diagnostic_interval: Duration::from_secs(60),
            timeout: Some(Duration::from_secs(15)),
            termination_grace: Duration::from_millis(1_000),
        };
        // Ask the supervisor to stop only once the unmarked child ignores
        // TERM. On a busy runner it might not even exist after 500 ms.
        let supervisor = ProcessSupervisor::new().unwrap();
        let result = thread::scope(|scope| {
            let asker = crate::threads::spawn_scoped(scope, || {
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    if std::fs::metadata(&pid_file).is_ok_and(|file| file.len() > 0) {
                        RECEIVED_SIGNAL.store(libc::SIGTERM, Ordering::SeqCst);
                        return;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
            let result = supervisor
                .supervise(&spec, options, &mut Vec::new())
                .unwrap();
            asker.join().unwrap_or_else(crate::threads::rethrow);
            result
        });
        drop(supervisor);
        assert_eq!(result.interrupted_signal, Some(ForwardedSignal::Sigterm));
        let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
        assert!(!pid.trim().is_empty(), "the unmarked process never started");
        let state = || {
            let out = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(state().is_empty() || state().starts_with('Z')) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let left = state();
        assert!(
            left.is_empty() || left.starts_with('Z'),
            "still running: {left}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn ends_a_group_orphaned_as_its_command_ends(moves_after: &str) {
        let root = std::env::temp_dir().join(format!(
            "supercov-detached-orphan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let pid_file = root.join("pid");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                format!(
                    "trap \"perl -e '\\$SIG{{TERM}} = \\\"IGNORE\\\"; select(undef, undef, undef, {moves_after}); setpgrp(0, 0); sleep 30' & echo \\$! > '{}'; exit 0\" TERM; while :; do sleep 0.1; done",
                    pid_file.display(),
                    moves_after = moves_after,
                )
                .into(),
            ],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let options = SupervisionOptions {
            diagnostic_interval: Duration::from_secs(60),
            timeout: Some(Duration::from_millis(500)),
            termination_grace: Duration::from_millis(1_000),
        };
        let result = supervise_command(&spec, options, &mut Vec::new()).unwrap();
        assert!(result.timed_out);
        // The command writes the orphan's pid as it starts it, before the
        // command ends: the orphan writing its own lost the race to
        // Supercov ending it early, which is no failure (Linux CI).
        let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
        assert!(!pid.trim().is_empty(), "the orphan never started");
        // Gone, or a zombie no one has reaped yet.
        let alive = || {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
            !pid.trim().is_empty() && !state.is_empty() && !state.starts_with('Z')
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let outlived = alive();
        if outlived {
            let _ = Command::new("kill").args(["-9", pid.trim()]).status();
        }
        assert!(
            !outlived,
            "the group {pid} orphaned as its command ended outlived it"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A command that ends at once on its signal, while a process group it
    /// started apart from it (a web server) takes its time over the same
    /// signal: the group is gone by the time the command's end is returned,
    /// ended at the grace's end. Before, it outlived the command by its own
    /// 30 s.
    #[cfg(unix)]
    #[test]
    fn a_group_that_outlasts_a_command_ended_by_its_signal_is_ended_too() {
        let root = std::env::temp_dir().join(format!(
            "supercov-detached-lingers-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let pid_file = root.join("pid");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                format!(
                    "trap 'exit 0' TERM; perl -e 'setpgrp(0, 0); $SIG{{TERM}} = \"IGNORE\"; sleep 30' & echo $! > '{}'; while :; do sleep 0.1; done",
                    pid_file.display()
                )
                .into(),
            ],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let options = SupervisionOptions {
            diagnostic_interval: Duration::from_secs(60),
            timeout: Some(Duration::from_millis(1_000)),
            termination_grace: Duration::from_millis(1_000),
        };
        let result = supervise_command(&spec, options, &mut Vec::new()).unwrap();
        assert!(result.timed_out);
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        // Gone, or a zombie no one has reaped yet; SIGKILL takes a moment
        // to land.
        let alive = || {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
            !state.is_empty() && !state.starts_with('Z')
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        while alive() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the group {pid} outlived the command");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Of a list of processes, the groups apart: not the command's own, not
    /// this process's (a signal there would end Supercov), and none for a
    /// process that is gone.
    #[cfg(unix)]
    #[test]
    fn only_the_groups_apart_from_the_command_and_supercov_are_signalled() {
        use std::os::unix::process::CommandExt;
        let spawn = || {
            Command::new("sleep")
                .arg("30")
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let (mut own, mut apart) = (spawn(), spawn());
        let snapshot = |pid: u32| ProcessSnapshot {
            pid,
            parent_pid: std::process::id(),
            state: None,
            cpu_tenths: None,
            executable: "sleep".into(),
        };
        let processes = [
            snapshot(own.id()),
            snapshot(apart.id()),
            snapshot(std::process::id()),
            // No such process.
            snapshot(0x7fff_fff0),
        ];
        assert_eq!(
            groups_apart(&processes, own.id() as i32),
            [apart.id() as i32].into()
        );
        for child in [&mut own, &mut apart] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[cfg(windows)]
    #[test]
    fn timeout_terminates_the_complete_windows_job() {
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-windows-job-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        struct RemoveOnDrop(PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = RemoveOnDrop(root.clone());
        let ready = root.join("descendant-ready");
        let timed_out = root.join("command-timed-out");
        let marker = root.join("descendant-survived");
        let mut environment = std::env::vars_os().collect::<Vec<_>>();
        environment.extend([
            ("SUPERCOV_WINDOWS_PARENT_HELPER".into(), "1".into()),
            ("SUPERCOV_WINDOWS_READY".into(), ready.as_os_str().into()),
            (
                "SUPERCOV_WINDOWS_TIMED_OUT".into(),
                timed_out.as_os_str().into(),
            ),
            ("SUPERCOV_WINDOWS_MARKER".into(), marker.as_os_str().into()),
        ]);
        let spec = CommandSpec {
            program: std::env::current_exe().unwrap().into_os_string(),
            arguments: vec![
                "--ignored".into(),
                "windows_timeout_parent_helper".into(),
                "--nocapture".into(),
            ],
            cwd: root,
            environment: Some(environment),
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        // The command must have started its descendant when its time is up. On
        // a busy runner two process starts took longer than 750 ms, so a
        // timeout that came too early to say anything is followed by a longer.
        for seconds in [1, 5, 25] {
            let mut diagnostics = Vec::new();
            let result = supervise_command(
                &spec,
                SupervisionOptions {
                    diagnostic_interval: Duration::from_secs(60),
                    timeout: Some(Duration::from_secs(seconds)),
                    termination_grace: Duration::from_millis(50),
                },
                &mut diagnostics,
            )
            .unwrap();
            assert!(result.timed_out);
            assert_eq!(result.exit_code(), COMMAND_TIMEOUT_EXIT_CODE);
            assert!(
                String::from_utf8(diagnostics)
                    .unwrap()
                    .contains("terminating process group")
            );
            if ready.exists() {
                break;
            }
        }
        assert!(
            ready.exists(),
            "the descendant did not start in any of the timeouts"
        );
        // A descendant still running answers this within milliseconds.
        fs::write(&timed_out, b"").unwrap();
        thread::sleep(Duration::from_millis(1_000));
        assert!(
            !marker.exists(),
            "a descendant escaped the Windows Job Object after timeout"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "subprocess helper for timeout_terminates_the_complete_windows_job"]
    fn windows_timeout_parent_helper() {
        if std::env::var_os("SUPERCOV_WINDOWS_PARENT_HELPER").is_none() {
            return;
        }
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "windows_timeout_marker_helper", "--nocapture"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
            .wait()
            .unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "subprocess helper for timeout_terminates_the_complete_windows_job"]
    fn windows_timeout_marker_helper() {
        use std::fs;

        if std::env::var_os("SUPERCOV_WINDOWS_PARENT_HELPER").is_none() {
            return;
        }
        let path = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
        fs::write(path("SUPERCOV_WINDOWS_READY"), b"").unwrap();
        let timed_out = path("SUPERCOV_WINDOWS_TIMED_OUT");
        // Longer than the longest timeout, and not for ever if the test ends
        // without the job ending this.
        let started = Instant::now();
        while !timed_out.exists() {
            if started.elapsed() > Duration::from_secs(60) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        fs::write(path("SUPERCOV_WINDOWS_MARKER"), b"escaped").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_write_failures_never_change_the_child_result() {
        struct BrokenWriter;
        impl Write for BrokenWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "closed diagnostic stream",
                ))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec!["-c".into(), "sleep 0.05; exit 0".into()],
            cwd: std::env::current_dir().unwrap(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let result = supervise_command(
            &spec,
            SupervisionOptions {
                diagnostic_interval: Duration::from_millis(10),
                timeout: None,
                termination_grace: Duration::from_millis(50),
            },
            &mut BrokenWriter,
        )
        .unwrap();
        assert_eq!(result.exit_code(), 0);
        // Nor does a timeout line nobody reads.
        let slow = CommandSpec {
            arguments: vec!["-c".into(), "sleep 5".into()],
            ..spec
        };
        let result = supervise_command(
            &slow,
            SupervisionOptions {
                diagnostic_interval: Duration::from_secs(60),
                timeout: Some(Duration::from_millis(50)),
                termination_grace: Duration::from_millis(50),
            },
            &mut BrokenWriter,
        )
        .unwrap();
        assert!(result.timed_out);
    }

    /// A terminal of the user's: what is written to the second shows at the
    /// first.
    #[cfg(unix)]
    fn user_terminal() -> (std::fs::File, std::fs::File) {
        let (mut screen, mut users) = (-1, -1);
        // SAFETY: the two descriptors are owned by nothing else.
        unsafe {
            assert_eq!(
                libc::openpty(
                    &mut screen,
                    &mut users,
                    std::ptr::null_mut(),
                    std::ptr::null_mut::<libc::termios>(),
                    std::ptr::null_mut::<libc::winsize>(),
                ),
                0
            );
            (
                std::fs::File::from_raw_fd(screen),
                std::fs::File::from_raw_fd(users),
            )
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_terminal_is_copied_and_only_one_file_is_one_place() {
        let null = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/null")
                .unwrap()
        };
        assert!(Terminal::like(null()).is_none());
        let root = scratch_directory("one-place");
        let first = std::fs::File::create(root.join("first")).unwrap();
        let second = std::fs::File::create(root.join("second")).unwrap();
        assert!(one_place(&first, &first.try_clone().unwrap()));
        // Another file on the same device, and a device elsewhere.
        assert!(!one_place(&first, &second));
        assert!(!one_place(&first, &null()));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A user's terminal that has gone takes nothing more: the relay ends at
    /// the next line, or the next piece of a long one, though the command
    /// still holds its end. Its size, asked for while it waits, is not
    /// there to give.
    #[cfg(unix)]
    #[test]
    fn a_terminal_the_user_has_closed_ends_the_relay_at_its_next_write() {
        for written in [b"a line\n".to_vec(), vec![b'x'; RELAY_LINE_LIMIT * 2]] {
            let (screen, users) = user_terminal();
            let (terminal, mut theirs) = Terminal::like(users).expect("a terminal");
            drop(screen);
            let ended = relay_terminal(terminal, ConsoleNames::default());
            assert!(
                ended
                    .recv_timeout(TERMINAL_SIZE_EVERY + Duration::from_millis(50))
                    .is_err(),
                "nothing written, nothing ended"
            );
            let writer = crate::threads::spawn(move || {
                let _ = theirs.write_all(&written);
                theirs
            });
            ended
                .recv_timeout(Duration::from_secs(10))
                .expect("the relay ends with the user's terminal");
            drop(writer.join().unwrap());
        }
    }

    /// A line with no end -- a prompt -- reaches the terminal once the
    /// command has paused a moment, not when the terminal's size is next
    /// asked for.
    #[cfg(unix)]
    #[test]
    fn a_prompt_reaches_the_terminal_after_a_short_pause() {
        let (mut screen, users) = user_terminal();
        let (terminal, mut theirs) = Terminal::like(users).expect("a terminal");
        let started = Instant::now();
        let ended = relay_terminal(terminal, ConsoleNames::default());
        theirs.write_all(b"continue? ").unwrap();
        let mut seen = Vec::new();
        let mut buffer = [0_u8; 64];
        while !seen.ends_with(b"continue? ") {
            let read = screen.read(&mut buffer).unwrap();
            seen.extend_from_slice(&buffer[..read]);
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        drop(theirs);
        drop(screen);
        let _ = ended.recv_timeout(Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn a_line_longer_than_the_limit_reaches_the_terminal_whole() {
        let (mut screen, users) = user_terminal();
        let (terminal, mut theirs) = Terminal::like(users).expect("a terminal");
        let ended = relay_terminal(terminal, ConsoleNames::default());
        let expected = RELAY_LINE_LIMIT * 2 + 2;
        let shown = crate::threads::spawn(move || {
            let mut shown = Vec::new();
            let mut buffer = [0_u8; 8192];
            while shown.len() < expected {
                match screen.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => shown.extend_from_slice(&buffer[..read]),
                }
            }
            shown
        });
        theirs.write_all(&vec![b'x'; RELAY_LINE_LIMIT * 2]).unwrap();
        theirs.write_all(b"\n").unwrap();
        drop(theirs);
        ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the relay ends when the command has gone");
        let shown = shown.join().unwrap();
        assert_eq!(shown.len(), expected);
        assert!(shown.ends_with(b"x\r\n"));
    }

    /// Each stream that is a terminal gets a terminal of its own, unless the
    /// two are one terminal; each that is not is relayed, down one pipe when
    /// both go to one place.
    #[cfg(unix)]
    #[test]
    fn each_stream_is_relayed_through_what_it_is() {
        let request =
            |stdout, stderr| Relays::request_for(&mut Command::new("true"), stdout, stderr);
        let (_first_screen, first) = user_terminal();
        let (_second_screen, second) = user_terminal();
        let apart = request((true, Some(first)), (true, Some(second)));
        assert_eq!(apart.terminals.len(), 2);
        assert!(apart.stdout.is_none() && apart.stderr.is_none() && apart.both.is_none());

        let (_screen, users) = user_terminal();
        let together = request(
            (true, Some(users.try_clone().unwrap())),
            (true, Some(users)),
        );
        assert_eq!(together.terminals.len(), 1);

        let root = scratch_directory("relay-targets");
        let log = std::fs::File::create(root.join("log")).unwrap();
        let one_log = request((false, Some(log.try_clone().unwrap())), (false, Some(log)));
        assert!(one_log.both.is_some() && one_log.stderr.is_none());

        let (_screen, users) = user_terminal();
        let file = std::fs::File::create(root.join("out")).unwrap();
        let mixed = request((false, Some(file)), (true, Some(users)));
        assert!(mixed.stdout.is_some() && mixed.stderr.is_none() && mixed.both.is_none());
        assert_eq!(mixed.terminals.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// One combined log and two separate ones both belong to the current
    /// command. A previous command's pipes do not, even in the same build.
    #[cfg(unix)]
    #[test]
    fn only_the_last_commands_pipes_are_kept() {
        use crate::cpp_streams::{Pipes, names};

        let root = scratch_directory("command-pipes");
        let (before, _writer) = io::pipe().unwrap();
        let previous = format!("1{}", names(&before)[0]);
        for (shared, record) in [(true, true), (false, true), (true, false), (false, false)] {
            let mut pipes = Pipes::default();
            pipes.given(&before);
            assert!(pipes.is_ours(&previous));
            let out = std::fs::File::create(root.join("out")).unwrap();
            let err = if shared {
                out.try_clone().unwrap()
            } else {
                std::fs::File::create(root.join("err")).unwrap()
            };
            let mut command = Command::new("true");
            let targets = Relays::request_for(&mut command, (false, Some(out)), (false, Some(err)));
            let mut child = command.spawn().unwrap();
            drop(command);
            let current = if shared {
                vec![names(&targets.both.as_ref().unwrap().0)]
            } else {
                vec![
                    names(child.stdout.as_ref().unwrap()),
                    names(child.stderr.as_ref().unwrap()),
                ]
            };
            let console = ConsoleNames::default();
            let relays = Relays::start(
                &mut child,
                targets,
                Some(&console),
                record.then_some(&mut pipes),
            );
            assert!(child.wait().unwrap().success());
            relays.finish();
            for stream in current {
                assert_eq!(pipes.is_ours(&format!("1{}", stream[0])), record);
            }
            assert_ne!(pipes.is_ours(&previous), record);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A partial line -- a prompt -- passed on to a user's terminal that has
    /// gone ends the relay too.
    #[cfg(unix)]
    #[test]
    fn a_prompt_for_a_terminal_the_user_has_closed_ends_the_relay() {
        let (screen, users) = user_terminal();
        let (terminal, mut theirs) = Terminal::like(users).expect("a terminal");
        drop(screen);
        let ended = relay_terminal(terminal, ConsoleNames::default());
        theirs.write_all(b"continue? ").unwrap();
        ended
            .recv_timeout(Duration::from_secs(10))
            .expect("the relay ends with the user's terminal");
    }

    /// A signal that cannot be caught is refused, and the signals recorded
    /// before it are put back as they were.
    #[cfg(unix)]
    #[test]
    fn a_signal_that_cannot_be_recorded_puts_back_those_that_were() {
        let disposition = || {
            // SAFETY: a null new action only reads the current one.
            unsafe {
                let mut current: libc::sigaction = std::mem::zeroed();
                assert_eq!(
                    libc::sigaction(libc::SIGUSR1, std::ptr::null(), &mut current),
                    0
                );
                current.sa_sigaction
            }
        };
        let before = disposition();
        assert!(matches!(
            SignalFlags::install_for(&[libc::SIGUSR1, libc::SIGKILL]),
            Err(SupervisionError::Signal(_))
        ));
        assert_eq!(disposition(), before);
        // Refused first, nothing is put back; asked for none, none is kept.
        assert!(SignalFlags::install_for(&[libc::SIGKILL]).is_err());
        let none = SignalFlags::install_for(&[]).unwrap();
        // A hangup the guard saw is read as one.
        RECEIVED_SIGNAL.store(libc::SIGHUP, Ordering::SeqCst);
        assert_eq!(none.received(), Some(ForwardedSignal::Sighup));
        drop(none);
        assert_eq!(RECEIVED_SIGNAL.load(Ordering::SeqCst), 0);
    }

    /// While a recorder lives, a hangup, an interrupt or a termination is
    /// recorded, and kept once it is gone; the signal's earlier handling
    /// comes back with its end.
    #[cfg(unix)]
    #[test]
    fn an_interruption_recorder_keeps_the_signal_the_process_was_sent() {
        // No supervisor listens meanwhile: the signal is this test's alone.
        let _exclusive = SIGNAL_HANDLER_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let disposition = || {
            // SAFETY: a null new action only reads the current one.
            unsafe {
                let mut current: libc::sigaction = std::mem::zeroed();
                libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current);
                current.sa_sigaction
            }
        };
        let before = disposition();
        INTERRUPTION.store(0, Ordering::SeqCst);
        assert_eq!(interruption(), None);
        let recorder = InterruptionRecorder::install();
        // SAFETY: the recorder's handler takes the signal.
        unsafe { libc::raise(libc::SIGHUP) };
        drop(recorder);
        assert_eq!(disposition(), before);
        assert_eq!(interruption(), Some(ForwardedSignal::Sighup));
        for (raw, signal) in [
            (libc::SIGINT, ForwardedSignal::Sigint),
            (libc::SIGTERM, ForwardedSignal::Sigterm),
        ] {
            INTERRUPTION.store(raw, Ordering::SeqCst);
            assert_eq!(interruption(), Some(signal));
        }
        INTERRUPTION.store(0, Ordering::SeqCst);
        RECEIVED_SIGNAL.store(0, Ordering::SeqCst);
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

    /// A diagnostic is one line unless verbose output is asked for.
    #[cfg(unix)]
    #[test]
    fn a_diagnostic_is_one_line_unless_verbose() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let written = |verbose| {
            let mut writer = Vec::new();
            write_diagnostic(&child, Instant::now(), verbose, &mut writer);
            String::from_utf8(writer).unwrap()
        };
        let brief = written(false);
        assert_eq!(brief.lines().count(), 1, "{brief}");
        let full = written(true);
        assert!(full.lines().count() > 1, "{full}");
        for diagnostic in [&brief, &full] {
            assert!(
                diagnostic.starts_with("[supercov] command still running after "),
                "{diagnostic}"
            );
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Ctrl-C at a lent keyboard interrupts the run, whether the command
    /// died of the signal or exited as a shell does for it; not when the
    /// keyboard was not lent, the run was already interrupted or had timed
    /// out, or the command ended otherwise.
    #[cfg(unix)]
    #[test]
    fn ctrl_c_at_a_lent_keyboard_interrupts_the_run() {
        let sigint = Some(libc::SIGINT);
        let shell = Some(128 + libc::SIGINT);
        assert!(interrupted_at_the_keyboard(true, None, false, None, sigint));
        assert!(interrupted_at_the_keyboard(true, None, false, shell, None));
        assert!(!interrupted_at_the_keyboard(
            false, None, false, None, sigint
        ));
        assert!(!interrupted_at_the_keyboard(
            true,
            Some(ForwardedSignal::Sigterm),
            false,
            None,
            sigint
        ));
        assert!(!interrupted_at_the_keyboard(true, None, true, None, sigint));
        assert!(!interrupted_at_the_keyboard(
            true,
            None,
            false,
            Some(1),
            None
        ));
    }

    /// A command already collected has no stop to report.
    #[cfg(unix)]
    #[test]
    fn a_command_already_collected_is_not_stopped() {
        let mut child = Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        assert_eq!(Keyboard::stopped(&child), None);
    }

    /// A watchdog that never says it is ready refuses the command before it
    /// runs. The command waited for it for good while this process held the
    /// readiness pipe too.
    #[cfg(unix)]
    #[test]
    fn a_watchdog_that_never_says_it_is_ready_refuses_the_command() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch_directory("never-ready");
        // One that ends saying nothing, and one that says something else.
        let silent = root.join("silent-watchdog");
        let other = root.join("other-watchdog");
        for (watchdog, script) in [
            (&silent, "#!/bin/sh\n"),
            (&other, "#!/bin/sh\nprintf x >&3\n"),
        ] {
            std::fs::write(watchdog, script).unwrap();
            std::fs::set_permissions(watchdog, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for watchdog in [&silent, &other] {
            let supervisor = ProcessSupervisor::new_crash_safe(watchdog).unwrap();
            let marker = root.join("ran");
            let spec = CommandSpec {
                program: "touch".into(),
                arguments: vec![marker.clone().into()],
                cwd: root.clone(),
                environment: None,
                captured_output: None,
                keep_failed_output: false,
                console: None,
            };
            let refused =
                supervisor.supervise(&spec, SupervisionOptions::default(), &mut Vec::new());
            assert_eq!(
                refused.as_ref().map(|_| ()).map_err(ToString::to_string),
                Err("could not start the watchdog that stops the command if Supercov is killed: it ended before the command started".into()),
                "{}",
                watchdog.display()
            );
            assert!(!marker.exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_program_is_refused_before_anything_starts() {
        let spec = CommandSpec {
            program: OsString::new(),
            arguments: Vec::new(),
            cwd: std::env::current_dir().unwrap(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        assert!(matches!(
            spec.command(),
            Err(SupervisionError::EmptyCommand)
        ));
    }

    #[test]
    fn a_diagnostic_says_what_it_does_not_know() {
        assert_eq!(
            format_process_diagnostic(20, Duration::from_millis(1_500), &[]),
            "[supercov] command still running after 2s\n  pid=20 process details unavailable"
        );
        assert_eq!(
            format_process_diagnostic(
                20,
                Duration::from_millis(500),
                &[ProcessSnapshot {
                    pid: 20,
                    parent_pid: 10,
                    executable: "node".into(),
                    state: None,
                    cpu_tenths: None,
                }],
            ),
            "[supercov] command still running after 500ms\n  pid=20 ppid=10 exe=node"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_watchdog_that_is_not_a_file_is_refused() {
        let root = scratch_directory("watchdog");
        assert!(matches!(
            ProcessSupervisor::new_crash_safe(&root),
            Err(SupervisionError::PlatformOperation {
                operation: "validate parent-death watchdog executable",
                ..
            })
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A command is not started once the run has been told to stop, and
    /// options that cannot be kept, a command that names nothing and one that
    /// cannot start are refused before anything runs.
    #[cfg(unix)]
    #[test]
    fn a_command_is_not_started_after_a_signal_or_when_it_cannot_be() {
        let root = scratch_directory("not-started");
        let marker = root.join("ran");
        let spec = CommandSpec {
            program: "/bin/sh".into(),
            arguments: vec!["-c".into(), format!("touch '{}'", marker.display()).into()],
            cwd: root.clone(),
            environment: None,
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        // A supervisor that cannot forward the user's signals is none.
        assert!(matches!(
            crate::fault::during("signal-install", ProcessSupervisor::new),
            Err(SupervisionError::Signal(_))
        ));
        let supervisor = ProcessSupervisor::new().unwrap();
        let never = SupervisionOptions {
            diagnostic_interval: Duration::ZERO,
            ..SupervisionOptions::default()
        };
        assert!(supervisor.supervise(&spec, never, &mut Vec::new()).is_err());
        let empty = CommandSpec {
            program: "".into(),
            ..spec.clone()
        };
        let absent = CommandSpec {
            program: "/nonexistent/supercov-command".into(),
            ..spec.clone()
        };
        for refused in [&empty, &absent] {
            assert!(
                supervisor
                    .supervise(refused, SupervisionOptions::default(), &mut Vec::new())
                    .is_err()
            );
        }
        // A watchdog that is not there, or is no file, is refused.
        for watchdog in [root.join("absent"), root.clone()] {
            assert!(matches!(
                ProcessSupervisor::new_crash_safe(&watchdog),
                Err(SupervisionError::PlatformOperation { .. })
            ));
        }
        RECEIVED_SIGNAL.store(libc::SIGTERM, Ordering::SeqCst);
        let result = supervisor
            .supervise(&spec, SupervisionOptions::default(), &mut Vec::new())
            .unwrap();
        drop(supervisor);
        assert_eq!(result.interrupted_signal, Some(ForwardedSignal::Sigterm));
        assert_eq!(result.exit_code(), 143);
        assert!(!marker.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Without a terminal to lend, a command stopped for one is left as it
    /// stands, as is one stopped by Ctrl-Z or stopped again once lent it.
    #[cfg(unix)]
    #[test]
    fn a_command_stopped_for_a_terminal_that_cannot_be_lent_is_left_stopped() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut keyboard = Keyboard {
            terminal: Some(
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/null")
                    .unwrap(),
            ),
            lent: false,
        };
        assert!(!keyboard.command_stopped(&mut child, libc::SIGTTIN));
        assert!(!keyboard.lent);
        assert!(!keyboard.command_stopped(&mut child, libc::SIGTSTP));
        keyboard.lent = true;
        assert!(!keyboard.command_stopped(&mut child, libc::SIGTTOU));
        drop(keyboard);
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// A command that is no process group's leader is signalled itself.
    #[cfg(unix)]
    #[test]
    fn a_command_without_a_group_of_its_own_is_signalled_alone() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        signal_process_group(&mut child, libc::SIGKILL);
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }
}

#[cfg(test)]
mod console_name_tests {
    use super::*;

    /// A path Go prints from the copy (`../../../../pkg/a.go`) reads as it
    /// would from the project, wherever it stands in the line and with either
    /// separator; text that only contains the prefix inside a word, or reaches
    /// above the project, is left as printed.
    #[test]
    fn a_path_printed_from_the_copy_reads_from_the_project() {
        let names = ConsoleNames {
            places: Vec::new(),
            up_to_the_project: Some("../../".into()),
            heard: None,
        };
        for (printed, shown) in [
            ("../../pkg/a.go:12: failed", "pkg/a.go:12: failed"),
            ("--- FAIL ../../a.go done", "--- FAIL ./a.go done"),
            ("at ..\\..\\pkg\\a.go:3", "at pkg\\a.go:3"),
            ("x../../pkg/a.go", "x../../pkg/a.go"),
            ("../../../outside.go", "../../../outside.go"),
            ("nothing to see", "nothing to see"),
        ] {
            assert_eq!(names.line(printed), shown, "{printed}");
        }
        let plain = ConsoleNames::default();
        assert_eq!(plain.line("../../a.go"), "../../a.go");
    }

    /// A caller hears the lines it wants, whatever their bytes, up to a
    /// limit; one that wants none hears nothing.
    #[test]
    fn a_caller_hears_the_lines_it_wants() {
        let heard = HeardLines::new(|line| line.contains("error"));
        let names = ConsoleNames {
            heard: Some(heard.clone()),
            ..ConsoleNames::default()
        };
        names.hear(b"one error\nfine\nerror \xff\n");
        assert_eq!(heard.text(), "one error\nerror \u{fffd}");
        names.hear("error\n".repeat(HEARD_LIMIT).as_bytes());
        assert_eq!(heard.text().lines().count(), HEARD_LIMIT);
        ConsoleNames::default().hear(b"error\n");
        assert_eq!(heard.text().lines().count(), HEARD_LIMIT);
    }

    #[test]
    fn a_zero_interval_or_timeout_is_refused() {
        let zero = Duration::ZERO;
        for options in [
            SupervisionOptions {
                diagnostic_interval: zero,
                ..SupervisionOptions::default()
            },
            SupervisionOptions {
                termination_grace: zero,
                ..SupervisionOptions::default()
            },
            SupervisionOptions {
                timeout: Some(zero),
                ..SupervisionOptions::default()
            },
        ] {
            assert!(validate_options(options).is_err(), "{options:?}");
        }
        assert!(validate_options(SupervisionOptions::default()).is_ok());
    }

    #[test]
    fn each_supervision_error_says_what_failed() {
        let failed = || io::Error::other("busy");
        let messages = [
            SupervisionError::InvalidMilliseconds {
                name: "timeout".into(),
            },
            SupervisionError::EmptyCommand,
            SupervisionError::Spawn {
                program: "node".into(),
                source: io::ErrorKind::NotFound.into(),
            },
            SupervisionError::Spawn {
                program: "node".into(),
                source: io::Error::from_raw_os_error(NOT_RUNNABLE),
            },
            SupervisionError::Spawn {
                program: "node".into(),
                source: failed(),
            },
            SupervisionError::Wait(failed()),
            SupervisionError::Signal(failed()),
            SupervisionError::PlatformOperation {
                operation: "create a pipe",
                source: failed(),
            },
            SupervisionError::UnsupportedPlatform("no process groups"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages[0],
            "timeout must be a positive integer number of milliseconds"
        );
        assert_eq!(messages[1], "test command must not be empty");
        assert!(
            messages[2].starts_with("could not spawn node: no such program: "),
            "{}",
            messages[2]
        );
        assert!(
            messages[3].starts_with("could not spawn node: not allowed to run: "),
            "{}",
            messages[3]
        );
        assert_eq!(messages[4], "could not spawn node: busy");
        assert_eq!(messages[5], "could not wait for test command: busy");
        assert_eq!(messages[6], "could not install signal forwarding: busy");
        assert_eq!(messages[7], "could not create a pipe: busy");
        assert_eq!(
            messages[8],
            "unsupported process supervision platform: no process groups"
        );
    }

    #[test]
    fn each_signal_and_process_state_has_its_names() {
        assert_eq!(
            ForwardedSignal::ALL.map(ForwardedSignal::name),
            ["SIGHUP", "SIGINT", "SIGTERM"]
        );
        assert_eq!(
            ForwardedSignal::ALL.map(ForwardedSignal::exit_code),
            [129, 130, 143]
        );
        #[cfg(unix)]
        assert_eq!(
            ForwardedSignal::ALL.map(ForwardedSignal::raw),
            [libc::SIGHUP, libc::SIGINT, libc::SIGTERM]
        );
        use sysinfo::ProcessStatus;
        let letters = [
            ProcessStatus::Idle,
            ProcessStatus::Run,
            ProcessStatus::Sleep,
            ProcessStatus::Stop,
            ProcessStatus::Zombie,
            ProcessStatus::Tracing,
            ProcessStatus::Dead,
            ProcessStatus::Wakekill,
            ProcessStatus::Waking,
            ProcessStatus::Parked,
            ProcessStatus::LockBlocked,
            ProcessStatus::UninterruptibleDiskSleep,
            ProcessStatus::Suspended,
            ProcessStatus::Unknown(9),
        ]
        .map(process_status);
        assert_eq!(
            letters,
            [
                "I", "R", "S", "T", "Z", "t", "X", "K", "W", "P", "L", "D", "S", "?"
            ]
        );
    }
}
