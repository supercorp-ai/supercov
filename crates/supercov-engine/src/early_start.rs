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
        let (reader, gate) = io::pipe().ok()?;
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
        // SAFETY: fcntl is async-signal-safe, and the descriptor is open in
        // the process that is made as it is here.
        unsafe {
            starting.pre_exec(move || {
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
        debug_assert!(
            self.command[1..] == spec.arguments && Path::new(&self.directory) == spec.cwd
        );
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
