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
    process::Child,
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

/// Node's options that read no file and change nothing before a preload.
fn starts_as_usual(option: &str) -> bool {
    let name = option.split('=').next().unwrap_or(option);
    name.starts_with("--test")
        || matches!(
            name,
            "-r" | "-e"
                | "-p"
                | "--"
                | "--conditions"
                | "--enable-source-maps"
                | "--eval"
                | "--experimental-strip-types"
                | "--experimental-test-coverage"
                | "--experimental-test-module-mocks"
                | "--experimental-transform-types"
                | "--experimental-vm-modules"
                | "--expose-gc"
                | "--import"
                | "--loader"
                | "--max-old-space-size"
                | "--max_old_space_size"
                | "--no-deprecation"
                | "--no-warnings"
                | "--print"
                | "--require"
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
        if !options.map(String::as_str).all(starts_as_usual) {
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
    program: PathBuf,
    arguments: Vec<OsString>,
    cwd: PathBuf,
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
        let environment = environment.into_iter().collect::<Environment>();
        // Node reads the options someone else gave it before it waits.
        if environment
            .get(OsStr::new(NODE_OPTIONS))
            .is_some_and(|own| !own.is_empty())
            || !cwd.is_dir()
        {
            return None;
        }
        let path = environment.get(OsStr::new("PATH")).map(OsString::as_os_str);
        let program = node_program(command, cwd, path)?;
        let (reader, gate) = io::pipe().ok()?;
        let wait = crate::javascript_run::node_option_value(&wait.display().to_string());
        let mut given = environment.clone();
        given.insert(
            NODE_OPTIONS.into(),
            format!("--require={wait} {node_options}").into(),
        );
        given.insert(GATE.into(), reader.as_raw_fd().to_string().into());
        let spec = CommandSpec {
            program: command[0].clone().into(),
            arguments: command[1..].iter().map(OsString::from).collect(),
            cwd: cwd.to_owned(),
            environment: Some(given.into_iter().collect()),
            captured_output: None,
            keep_failed_output: false,
            console: None,
        };
        let marker = supervision_marker();
        let mut starting = spec.command().ok()?;
        starting.env(&marker, "1");
        let descriptor = reader.as_raw_fd();
        // SAFETY: fcntl is async-signal-safe, and the descriptor is open in
        // the process that is made as it is here.
        unsafe {
            starting.pre_exec(move || {
                if libc::fcntl(descriptor, libc::F_SETFD, 0) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        let child = spawn_contained(&mut starting, &spec.program, Some(watchdog)).ok()?;
        Some(Self {
            child: Some(child),
            gate,
            marker,
            program,
            arguments: spec.arguments,
            cwd: spec.cwd,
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
        let same = spec.captured_output.is_none()
            && spec.console.is_none()
            && spec.arguments == self.arguments
            && spec.cwd == self.cwd
            && environment.get(OsStr::new(NODE_OPTIONS)) == Some(&self.node_options)
            && which(spec.program.to_str()?, &spec.cwd, path).as_ref() == Some(&self.program);
        if !same {
            return None;
        }
        let set = environment
            .iter()
            .filter(|(name, value)| self.environment.get(*name) != Some(*value))
            .map(|(name, value)| Some((name.to_str()?, value.to_str()?)))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let unset = self
            .environment
            .keys()
            .filter(|name| !environment.contains_key(*name))
            .map(|name| name.to_str())
            .collect::<Option<Vec<_>>>()?;
        let told = serde_json::json!({
            "directory": spec.cwd.to_str()?,
            "set": set,
            "unset": unset,
        });
        let told = format!("{told}\n");
        if told.len() > PIPE {
            return None;
        }
        // One that has ended has said why, and how it ended is how the
        // command did.
        let _ = self.gate.write_all(told.as_bytes());
        let (child, guard) = self.child.take()?;
        Some((child, guard, std::mem::take(&mut self.marker)))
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
