//! Cargo's compiler for the crates of the instrumented workspace.
//!
//! A cold build spends most of its time on the dependencies, which read
//! nothing Supercov writes. Cargo starts on them while the workspace is still
//! being instrumented, and runs each workspace crate's rustc through this
//! program (`RUSTC_WORKSPACE_WRAPPER`), which holds the compilation until the
//! instrumented sources are all in place.
//!
//! Every build Supercov runs in a workspace names the same program, at the
//! same path, so that Cargo, which counts the wrapper among what a crate was
//! built with, finds the crates of one build fresh in the next. Outside an
//! early build it runs rustc at once.

use crate::fault_fs as fs;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// The program's name: Supercov's own executable, linked under this name,
/// runs as the gate.
pub const GATE_PROGRAM: &str = "supercov-rustc-gate";

/// The file an early build's gate waits on: `open` once the workspace is
/// ready, `shut` when it never will be.
pub(crate) const GATE_ENV: &str = "SUPERCOV_RUSTC_GATE";

const OPEN: &[u8] = b"open";
const SHUT: &[u8] = b"shut";

/// Whether the program was started as the gate: by its name.
pub fn invoked_as_gate(program: &Path) -> bool {
    program.file_stem().is_some_and(|stem| stem == GATE_PROGRAM)
}

/// The gate: `arguments` are the compiler and its arguments, as Cargo gives
/// a workspace wrapper. A crate's compilation waits for its gate to open;
/// Cargo's questions of the compiler -- its version, and what it builds for a
/// target, asked as a crate named `___` -- are answered at once. Returns the
/// exit code.
pub fn run(arguments: Vec<OsString>) -> i32 {
    let Some((compiler, rest)) = arguments.split_first() else {
        eprintln!("[supercov] the Rust compiler gate was given no compiler to run");
        return 101;
    };
    if let Some(gate) = std::env::var_os(GATE_ENV)
        && compiles_a_crate(rest)
        && !wait(Path::new(&gate))
    {
        eprintln!("[supercov] the instrumented workspace was not prepared; nothing was compiled");
        return 101;
    }
    let mut command = Command::new(compiler);
    command.args(rest);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        eprintln!(
            "[supercov] could not run {}: {error}",
            compiler.to_string_lossy()
        );
        101
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => status.code().unwrap_or(101),
        Err(error) => {
            eprintln!(
                "[supercov] could not run {}: {error}",
                compiler.to_string_lossy()
            );
            101
        }
    }
}

fn compiles_a_crate(arguments: &[OsString]) -> bool {
    arguments
        .windows(2)
        .any(|pair| pair[0] == "--crate-name" && pair[1] != "___")
}

/// Wait for `gate` to say: true once it is open.
fn wait(gate: &Path) -> bool {
    loop {
        match std::fs::read(gate) {
            Ok(state) if state == OPEN => return true,
            Ok(state) if state == SHUT => return false,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// The gate program for builds into `target_directory`, linked beside it
/// from the running executable, and kept while it is that executable.
pub(crate) fn program(target_directory: &Path) -> std::io::Result<PathBuf> {
    let directory = target_directory
        .parent()
        .unwrap_or(target_directory)
        .join("rustc-gate");
    let program = directory.join(format!("{GATE_PROGRAM}{}", std::env::consts::EXE_SUFFIX));
    let current = std::env::current_exe()?;
    let same = |left: &std::fs::Metadata, right: &std::fs::Metadata| {
        left.len() == right.len() && left.modified().ok() == right.modified().ok()
    };
    let running = fs::metadata(&current)?;
    if fs::metadata(&program).is_ok_and(|linked| same(&linked, &running)) {
        return Ok(program);
    }
    fs::create_dir_all(&directory)?;
    // Replaced whole, never rewritten where a build may be running it.
    let staged = directory.join(format!(
        "{GATE_PROGRAM}-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = fs::remove_file(&staged);
    if fs::hard_link(&current, &staged).is_err() {
        fs::copy(&current, &staged)?;
        std::fs::File::options()
            .write(true)
            .open(&staged)?
            .set_modified(running.modified()?)?;
    }
    fs::rename(&staged, &program)?;
    Ok(program)
}

/// A gate an early build waits on: opened once the workspace is ready, shut
/// if it is dropped unopened.
pub(crate) struct Gate {
    file: PathBuf,
    said: bool,
}

impl Gate {
    pub(crate) fn new(file: PathBuf) -> Self {
        Self { file, said: false }
    }

    pub(crate) fn file(&self) -> &Path {
        &self.file
    }

    pub(crate) fn open(mut self) -> std::io::Result<()> {
        self.say(OPEN)
    }

    fn say(&mut self, state: &[u8]) -> std::io::Result<()> {
        self.said = true;
        // Whole or not at all: a waiting gate reads it at any moment.
        let staged = self.file.with_extension("staged");
        fs::write(&staged, state)?;
        fs::rename(&staged, &self.file)
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        if !self.said {
            let _ = self.say(SHUT);
        }
    }
}
