//! A command's first process, started before all it needs is ready.
//!
//! Node takes some 30 ms to start before it reads a file of the project's,
//! and until then nothing it does depends on the copy. So where the command
//! is a Node program, its process is started as the run begins, in the copy
//! the last run left at the same path. It waits in a preload of its own
//! (`wait.cjs`), the first there is, and is told through a pipe what its
//! environment is once the new copy is in place.
//!
//! Python runs in the project itself. Its process loads Supercov's runtime
//! while the project is read, and waits before it reads its plan. Ruby's could
//! too, and gained nothing by it.
//!
//! It is the command's process only if it is what would be started then: the
//! same program, arguments, folder and Node options. Any other is ended, and
//! the command is started as it always is.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command},
};

use crate::process_supervision::{
    CommandSpec, ParentDeathGuard, spawn_contained, supervision_marker, which,
};

type Environment = BTreeMap<OsString, OsString>;

const GATE: &str = "SUPERCOV_GATE";
const NODE_OPTIONS: &str = "NODE_OPTIONS";
/// What a pipe holds everywhere before its reader has read any of it: the
/// process may still be starting when it is told to go on.
const PIPE: usize = 16 * 1024;

/// Node's options beside `--test` that it does not look at before it runs a
/// preload. A script named to it is made a whole path before that, of the
/// folder it is in by then.
fn starts_as_usual(option: &str) -> bool {
    let name = option.split('=').next().unwrap_or(option);
    name.starts_with("--test")
        || matches!(
            name,
            "--conditions"
                | "--enable-source-maps"
                | "--experimental-strip-types"
                | "--experimental-test-coverage"
                | "--experimental-test-module-mocks"
                | "--experimental-transform-types"
                | "--experimental-vm-modules"
                | "--expose-gc"
                | "--import"
                | "--max-old-space-size"
                | "--no-deprecation"
                | "--no-warnings"
                | "--trace-warnings"
                | "--unhandled-rejections"
        )
}

/// The program's file, where starting it starts Node and reads nothing of
/// the folder it is started in before Node's preloads.
fn node_program(command: &[String], cwd: &Path, path: Option<&OsStr>) -> Option<PathBuf> {
    let (program, arguments) = command.split_first()?;
    let is_node = |found: &Path| {
        // Not the script or the program of a version manager, which chooses
        // a Node by the files of the folder.
        crate::fault_fs::canonicalize(found)
            .is_ok_and(|real| real.file_name() == Some(OsStr::new("node")))
            && !starts_with(found, b"#!")
    };
    let found = which(program, cwd, path)?;
    let node = if starts_with(&found, b"#!/usr/bin/env node\n") {
        which("node", cwd, path)?
    } else {
        let options = arguments.iter().filter(|word| word.starts_with('-'));
        if !arguments.iter().any(|word| word == "--test")
            || !options.map(String::as_str).all(starts_as_usual)
        {
            return None;
        }
        found.clone()
    };
    // One in the project is the last copy's or the checkout's, which the new
    // copy may have another of.
    (is_node(&node) && found.is_absolute() && !found.starts_with(cwd)).then_some(found)
}

fn starts_with(file: &Path, bytes: &[u8]) -> bool {
    let mut start = Vec::new();
    let read = std::fs::File::open(file)
        .and_then(|file| file.take(bytes.len() as u64).read_to_end(&mut start));
    read.is_ok() && start == bytes
}

/// macOS makes no pipe that is closed on exec from the start: another thread's
/// can be a moment old when this process is made, which then holds it too. A
/// command's end is what gives it back otherwise, but this one waits for the
/// copy, and the copy for what git says into such a pipe: neither ended.
#[cfg(target_vendor = "apple")]
pub mod leaks {
    use std::sync::OnceLock;

    /// Descriptors are given out from the lowest, and a run that begins has
    /// far fewer open.
    const HIGHEST: usize = 1024;

    pub type Given = [bool; HIGHEST];

    /// Those Supercov was started with for its command to have, such as the
    /// job server's of make. Asked first while there is no other thread.
    pub fn given() -> &'static Given {
        static GIVEN: OnceLock<Given> = OnceLock::new();
        GIVEN.get_or_init(|| {
            std::array::from_fn(|descriptor| {
                // SAFETY: asks for a number's flags, whether it is open or not.
                let flags = unsafe { libc::fcntl(descriptor as i32, libc::F_GETFD) };
                flags >= 0 && flags & libc::FD_CLOEXEC == 0
            })
        })
    }

    /// Has every other one closed on exec. Async-signal-safe.
    pub(super) fn close(given: &Given) {
        for (descriptor, given) in given.iter().enumerate().skip(3) {
            if !given {
                // SAFETY: as above; one that is not open stays so.
                unsafe { libc::fcntl(descriptor as i32, libc::F_SETFD, libc::FD_CLOEXEC) };
            }
        }
    }
}

/// Whether starting `command` starts Python itself, which then loads
/// Supercov's runtime before anything of the project's.
fn is_python(command: &CommandSpec) -> bool {
    let path = command.environment.iter().flatten();
    let mut path = path.filter(|(name, _)| name == "PATH");
    let path = path.next().map(|(_, value)| value.as_os_str());
    let named = |word: &str| {
        word.rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with("python"))
    };
    // Not the script of a version manager, which chooses one by the folder.
    let is_one = |found: PathBuf| {
        crate::fault_fs::canonicalize(&found).is_ok_and(|real| named(&real.to_string_lossy()))
            && !starts_with(&found, b"#!")
    };
    let find = |program: &str| which(program, &command.cwd, path);
    let Some(found) = find(&command.program.to_string_lossy()) else {
        return false;
    };
    let mut start = Vec::new();
    let _ = std::fs::File::open(&found).and_then(|file| file.take(512).read_to_end(&mut start));
    let start = String::from_utf8_lossy(&start);
    let Some(line) = start
        .strip_prefix("#!")
        .and_then(|script| script.lines().next())
    else {
        // Options of its own may keep it from loading the runtime.
        let first = command.arguments.first().map(|word| word.to_string_lossy());
        let loads = first.is_some_and(|word| word == "-m" || !word.starts_with('-'));
        return loads && is_one(found);
    };
    match line.split_whitespace().collect::<Vec<_>>()[..] {
        ["/usr/bin/env", program] => named(program) && find(program).is_some_and(is_one),
        [program] => named(program) && is_one(program.into()),
        _ => false,
    }
}

/// What the process is told, as a line, once `spec` is to be started; `None`
/// where that is not what it was started as.
type Told = Box<dyn FnOnce(&CommandSpec) -> Option<String> + Send>;

pub(crate) struct EarlyStart {
    child: Option<(Child, Option<ParentDeathGuard>)>,
    gate: io::PipeWriter,
    marker: String,
    told: Option<Told>,
}

impl EarlyStart {
    /// Starts a Node `command` where it is to run, `cwd`, with `environment`
    /// and `node_options`; `None` where it is to be started once all is
    /// ready.
    pub(crate) fn node(
        command: &[String],
        cwd: &Path,
        environment: Vec<(OsString, OsString)>,
        node_options: &str,
        wait: &Path,
        watchdog: &Path,
    ) -> Option<Self> {
        let mut environment = environment.into_iter().collect::<Environment>();
        // Node reads the options someone else gave it before it waits.
        let own = environment.remove(OsStr::new(NODE_OPTIONS));
        if own.is_some_and(|own| !own.is_empty()) {
            return None;
        }
        let path = environment.get(OsStr::new("PATH")).map(OsString::as_os_str);
        let program = node_program(command, cwd, path)?;
        let directory = cwd.to_str()?.to_owned();
        let wait = crate::javascript_run::node_option_value(&wait.display().to_string());
        let mut starting = Command::new(&command[0]);
        starting
            .args(&command[1..])
            .current_dir(cwd)
            .env_clear()
            .envs(&environment)
            .env(NODE_OPTIONS, format!("--require={wait} {node_options}"));
        let node_options = OsString::from(node_options);
        let told = move |spec: &CommandSpec| {
            let now = spec
                .environment
                .iter()
                .flatten()
                .cloned()
                .collect::<Environment>();
            let path = now.get(OsStr::new("PATH")).map(OsString::as_os_str);
            let set = now
                .iter()
                .filter(|(name, value)| environment.get(*name) != Some(*value))
                .map(|(name, value)| (name.to_string_lossy(), value.to_string_lossy()))
                .collect::<BTreeMap<_, _>>();
            let told = serde_json::json!({ "directory": directory, "set": set }).to_string();
            let found = crate::fault::or(
                "early-program",
                || None,
                || which(&spec.program.to_string_lossy(), &spec.cwd, path),
            );
            let fits = crate::fault::or("early-pipe", || false, || told.len() < PIPE);
            // The rest is what the run began it with.
            let same = fits
                && now.get(OsStr::new(NODE_OPTIONS)) == Some(&node_options)
                && found == Some(program);
            same.then_some(told)
        };
        Self::start(starting, Some(watchdog), Box::new(told))
    }

    /// Starts `command`, whose runtime waits before it reads its plan; `None`
    /// where it does not start Python.
    pub(crate) fn in_place(command: &CommandSpec) -> Option<Self> {
        if !crate::fault::aside(|| is_python(command)) {
            return None;
        }
        let starting = command.command().expect("a program that was found");
        Self::start(starting, None, Box::new(|_| Some(String::new())))
    }

    fn start(mut starting: Command, watchdog: Option<&Path>, told: Told) -> Option<Self> {
        let (reader, gate) = crate::fault::io("early-gate", io::ErrorKind::Other, io::pipe).ok()?;
        let marker = supervision_marker();
        let descriptor = reader.as_raw_fd();
        starting.env(GATE, descriptor.to_string()).env(&marker, "1");
        #[cfg(target_vendor = "apple")]
        let given = leaks::given();
        // SAFETY: fcntl is async-signal-safe, and the descriptor is open in
        // the process that is made as it is here.
        unsafe {
            starting.pre_exec(move || {
                #[cfg(target_vendor = "apple")]
                leaks::close(given);
                libc::fcntl(descriptor, libc::F_SETFD, 0);
                Ok(())
            });
        }
        let program = starting.get_program().to_owned();
        let child = spawn_contained(&mut starting, &program, watchdog).ok()?;
        Some(Self {
            child: Some(child),
            gate,
            marker,
            told: Some(told),
        })
    }

    /// The process as that of `spec`, told to go on, with its marker; `None`
    /// where it is not what `spec` starts, and has ended.
    pub(crate) fn go_on(
        mut self,
        spec: &CommandSpec,
    ) -> Option<(Child, Option<ParentDeathGuard>, String)> {
        let told = self.told.take().and_then(|told| told(spec))?;
        // One that has ended has said why, and how it ended is how the
        // command did.
        let _ = self.gate.write_all(format!("{told}\n").as_bytes());
        let marker = std::mem::take(&mut self.marker);
        self.child
            .take()
            .map(|(child, guard)| (child, guard, marker))
    }
}

/// `EarlyStart::in_place` on a thread of its own. Where the run fails before
/// its command is to go on, dropping this ends the process, and only then is
/// what the run wrote removed: without Supercov's runtime it would not wait,
/// and run the project's tests.
pub(crate) struct Beside(Option<crate::threads::Thread<Option<EarlyStart>>>);

impl Beside {
    pub(crate) fn of(command: &CommandSpec) -> Self {
        let command = command.clone();
        let starting = move || EarlyStart::in_place(&command);
        Self(Some(crate::threads::spawn(starting)))
    }

    pub(crate) fn started(mut self) -> Option<EarlyStart> {
        let ended = self.0.take().map(crate::threads::Thread::join);
        ended.and_then(|started| started.unwrap_or_else(crate::threads::rethrow))
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        drop(self.0.take().map(crate::threads::Thread::join));
    }
}

impl Drop for EarlyStart {
    fn drop(&mut self) {
        if let Some((child, _guard)) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};

    use super::*;

    fn words(command: &str) -> Vec<String> {
        command.split(' ').map(str::to_owned).collect()
    }

    /// A directory of programs by their first line, and a Node.
    fn programs() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "supercov-early-start-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (file, text) in [
            ("bin/node", "ELF"),
            ("bin/npx", "#!/usr/bin/env node\nrun()\n"),
            ("bin/make", "ELF"),
            ("bin/pnpm", "#!/bin/sh\nexec node\n"),
            ("managed/node", "#!/bin/sh\nexec chosen\n"),
            ("copy/bin/mocha", "#!/usr/bin/env node\nrun()\n"),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        root
    }

    #[test]
    fn only_a_node_program_that_reads_nothing_first_starts_early() {
        let root = programs();
        let copy = root.join("copy");
        let found = |command: &str, path: &[&str]| {
            let path = std::env::join_paths(path.iter().map(|part| root.join(part))).unwrap();
            node_program(&words(command), &copy, Some(&path))
        };
        let bin = |name: &str| Some(root.join("bin").join(name));
        assert_eq!(found("npx mocha --require x", &["bin"]), bin("npx"));
        assert_eq!(found("node --test", &["bin"]), bin("node"));
        assert_eq!(
            found(
                "node --import tsx --test test/a.ts --test-timeout=5",
                &["bin"]
            ),
            bin("node")
        );
        for command in [
            // A script it makes a whole path of, a file it reads.
            "node test.js",
            "node --test --env-file=.env",
            "node --test -r ./setup.cjs",
            // Not Node, or not known to be.
            "make test",
            "pnpm test",
            "absent",
            // The copy's own.
            "bin/mocha",
        ] {
            assert_eq!(found(command, &["bin"]), None, "{command}");
        }
        // A version manager's, whose Node goes by the folder.
        assert_eq!(found("node --test", &["managed", "bin"]), None);
        assert_eq!(found("npx mocha", &["managed", "bin"]), None);
        // One whose Node is another program by that name.
        std::fs::create_dir(root.join("shims")).unwrap();
        std::os::unix::fs::symlink(root.join("bin/make"), root.join("shims/node")).unwrap();
        assert_eq!(found("node --test", &["shims", "bin"]), None);
        // One found from wherever Supercov is, which the copy is not.
        let bin = root.join("bin");
        let from_here = Path::new(&"../".repeat(64)).join(bin.strip_prefix("/").unwrap());
        let command = words("node --test");
        assert_eq!(
            node_program(&command, &copy, Some(from_here.as_os_str())),
            None
        );
        assert!(!starts_with(&root, b"#!"), "a directory");
        // A script with no Node to run it.
        std::fs::copy(root.join("bin/npx"), root.join("managed/npx")).unwrap();
        std::fs::remove_file(root.join("managed/node")).unwrap();
        assert_eq!(found("npx mocha", &["managed"]), None);
        assert_eq!(node_program(&[], &copy, None), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// One that waits holds no pipe of another thread's open.
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_pipe_made_as_it_starts_is_not_its_own() {
        use std::{io::Read, os::fd::FromRawFd};
        leaks::given();
        let mut ends = [0; 2];
        // SAFETY: the descriptors are this test's own, each owned once.
        let (mut read, write) = unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            (
                io::PipeReader::from_raw_fd(ends[0]),
                io::PipeWriter::from_raw_fd(ends[1]),
            )
        };
        let mut waiting = Command::new("/bin/sleep");
        waiting.arg("60");
        // SAFETY: as where a command starts early.
        unsafe {
            let given = leaks::given();
            waiting.pre_exec(move || {
                leaks::close(given);
                Ok(())
            });
        }
        let mut waiting = waiting.spawn().unwrap();
        drop(write);
        let began = std::time::Instant::now();
        assert_eq!(read.read(&mut [0]).unwrap(), 0);
        assert!(began.elapsed().as_secs() < 30);
        waiting.kill().unwrap();
        waiting.wait().unwrap();
    }

    #[test]
    fn a_process_that_cannot_start_early_is_left_for_later() {
        let root = programs();
        let copy = root.join("copy");
        let begin = |copy: &Path, options: &str| {
            let environment = [("PATH", root.join("bin").into_os_string())];
            let environment = environment
                .into_iter()
                .chain([(NODE_OPTIONS, options.into())]);
            let environment = environment.map(|(name, value)| (name.into(), value));
            let nowhere = Path::new("/nowhere");
            EarlyStart::node(
                &words("npx mocha"),
                copy,
                environment.collect(),
                "",
                nowhere,
                nowhere,
            )
        };
        assert!(begin(&copy, "--no-warnings").is_none());
        let unnamed = PathBuf::from(OsString::from_vec(b"/copy-\xff".to_vec()));
        assert!(begin(&unnamed, "").is_none());
        for fault in ["early-gate", "parent-death-pipe"] {
            assert!(crate::fault::during(fault, || begin(&copy, "")).is_none());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `command` in the project's folder, with `root`'s programs on PATH.
    fn spec(root: &Path, command: &str) -> CommandSpec {
        let mut command = command.split(' ').map(OsString::from);
        CommandSpec {
            program: command.next().unwrap(),
            arguments: command.collect(),
            cwd: root.join("copy"),
            environment: Some(vec![
                ("HOME".into(), "/".into()),
                ("PATH".into(), root.join("bin").into()),
            ]),
            captured_output: None,
            keep_failed_output: false,
            console: None,
        }
    }

    #[test]
    fn a_python_program_starts_in_place() {
        let root = programs();
        let python = root.join("bin/python3");
        for (file, text) in [
            ("bin/python3", "ELF".to_owned()),
            ("bin/pytest", format!("#!{}\nrun()\n", python.display())),
            ("bin/tox", "#!/usr/bin/env python3\nrun()\n".to_owned()),
            ("bin/lost", "#!/nowhere/python3\nrun()\n".to_owned()),
            ("bin/unfound", "#!/usr/bin/env python9\nrun()\n".to_owned()),
            (
                "bin/isolated",
                format!("#!{} -I\nrun()\n", python.display()),
            ),
            ("bin/shell", "#!/bin/sh\npython3\n".to_owned()),
            ("bin/chosen", "#!/usr/bin/env python\nrun()\n".to_owned()),
            ("bin/python", "#!/bin/sh\nexec chosen\n".to_owned()),
        ] {
            std::fs::write(root.join(file), text).unwrap();
            let runs = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(root.join(file), runs).unwrap();
        }
        let starts = |command: &str| is_python(&spec(&root, command));
        for command in ["python3 -m pytest", "python3 run.py", "pytest -q", "tox"] {
            assert!(starts(command), "{command}");
        }
        for command in [
            // It may not load the runtime, and so would not wait.
            "python3 -I run.py",
            "python3",
            "isolated",
            // Another program, one that is not there, a version manager's.
            "ruby test.rb",
            "make test",
            "shell",
            "absent",
            "lost",
            "unfound",
            "python run.py",
            "chosen",
            "npx mocha",
        ] {
            assert!(!starts(command), "{command}");
            assert!(EarlyStart::in_place(&spec(&root, command)).is_none());
        }
        let without = CommandSpec {
            environment: None,
            ..spec(&root, "python3 run.py")
        };
        assert!(!is_python(&without));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn it_goes_on_once_told_and_ends_when_it_is_not() {
        let root = programs();
        // A shell, whose script waits as a runtime does.
        let script = root.join("copy/run.sh");
        let waits = "/bin/cat /dev/fd/$SUPERCOV_GATE >told\nexit 7\n";
        std::fs::write(&script, waits).unwrap();
        let spec = spec(&root, "/bin/sh run.sh");
        let start = || {
            let told = Box::new(|_: &CommandSpec| Some(String::new()));
            EarlyStart::start(spec.command().unwrap(), None, told).unwrap()
        };
        let early = start();
        let pid = early.child.as_ref().unwrap().0.id();
        let (mut child, guard, marker) = early.go_on(&spec).unwrap();
        assert_eq!((child.id(), guard.is_none()), (pid, true));
        assert!(marker.starts_with("SUPERCOV_SUPERVISED"));
        assert_eq!(child.wait().unwrap().code(), Some(7));
        let told = root.join("copy/told");
        assert_eq!(std::fs::read_to_string(&told).unwrap(), "\n");
        let early = start();
        let pid = early.child.as_ref().unwrap().0.id() as i32;
        drop(early);
        // SAFETY: a signal of none, to ask whether the process is there.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
