//! A command's first process, started before the copy it runs in is made.
//!
//! Node takes some 30 ms to start before it reads a file of the project's,
//! and until then nothing it does depends on the copy. So where the command
//! is a Node program, its process is started as the run begins, in the copy
//! the last run left at the same path. It waits in a preload of its own
//! (`wait.cjs`), the first there is, and is told through a pipe what its
//! environment is once the new copy is in place.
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

pub(crate) struct EarlyStart {
    child: Option<(Child, Option<ParentDeathGuard>)>,
    gate: io::PipeWriter,
    marker: String,
    /// The file the command's program is.
    program: PathBuf,
    command: Vec<OsString>,
    directory: String,
    node_options: OsString,
    /// Without what is the wait's own.
    environment: Environment,
}

impl EarlyStart {
    /// Starts `command` where it is to run, `cwd`, with `environment` and
    /// `node_options`; `None` where it is to be started once all is ready.
    pub(crate) fn begin(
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
        let command = command.iter().map(OsString::from).collect::<Vec<_>>();
        let (reader, gate) = crate::fault::io("early-gate", io::ErrorKind::Other, io::pipe).ok()?;
        let wait = crate::javascript_run::node_option_value(&wait.display().to_string());
        let marker = supervision_marker();
        let descriptor = reader.as_raw_fd();
        let mut starting = Command::new(&command[0]);
        starting
            .args(&command[1..])
            .current_dir(cwd)
            .env_clear()
            .envs(&environment)
            .env(NODE_OPTIONS, format!("--require={wait} {node_options}"))
            .env(GATE, descriptor.to_string())
            .env(&marker, "1");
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
        let child = spawn_contained(&mut starting, &command[0], Some(watchdog)).ok()?;
        Some(Self {
            child: Some(child),
            gate,
            marker,
            program,
            command,
            directory,
            node_options: node_options.into(),
            environment,
        })
    }

    /// The process as that of `spec`, told to go on, with its marker; `None`
    /// where it is not what `spec` starts, and has ended.
    pub(crate) fn go_on(
        mut self,
        spec: &CommandSpec,
    ) -> Option<(Child, Option<ParentDeathGuard>, String)> {
        let environment = spec
            .environment
            .iter()
            .flatten()
            .cloned()
            .collect::<Environment>();
        let path = environment.get(OsStr::new("PATH")).map(OsString::as_os_str);
        let set = environment
            .iter()
            .filter(|(name, value)| self.environment.get(*name) != Some(*value))
            .map(|(name, value)| (name.to_string_lossy(), value.to_string_lossy()))
            .collect::<BTreeMap<_, _>>();
        let told = serde_json::json!({ "directory": self.directory, "set": set });
        let told = format!("{told}\n");
        let program = crate::fault::or(
            "early-program",
            || None,
            || which(&spec.program.to_string_lossy(), &spec.cwd, path),
        );
        let fits = crate::fault::or("early-pipe", || false, || told.len() <= PIPE);
        let same = fits
            && environment.get(OsStr::new(NODE_OPTIONS)) == Some(&self.node_options)
            && program.as_ref() == Some(&self.program);
        // The rest is what the run began it with.
        debug_assert_eq!(self.command[1..], spec.arguments);
        debug_assert_eq!(Path::new(&self.directory), spec.cwd);
        if !same {
            return None;
        }
        // One that has ended has said why, and how it ended is how the
        // command did.
        let _ = self.gate.write_all(told.as_bytes());
        let marker = std::mem::take(&mut self.marker);
        self.child
            .take()
            .map(|(child, guard)| (child, guard, marker))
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
            EarlyStart::begin(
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
}
