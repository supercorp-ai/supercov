//! Stands in front of the compiler: adds the runtime header, and when a rewritten file does
//! not compile, takes the switches the errors point at out of it and tries again.

use crate::project::{Config, Project, State};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn unit(arguments: &[String]) -> Option<&String> {
    arguments.iter().find(|a| !a.starts_with('-') && crate::project::is_unit(a))
}

pub fn run(state: &Path, arguments: &[String]) -> i32 {
    let (compiler, rest) = arguments.split_first().expect("a compiler to run");
    let compiles = rest.iter().any(|a| a == "-c");
    let source = unit(rest).filter(|_| compiles).cloned();
    let Some(source) = source else {
        // Links, and the checks a build system makes before it compiles
        return failed(Command::new(compiler).args(rest).exec());
    };
    let clang = Path::new(compiler).file_name().is_some_and(|n| n.to_string_lossy().contains("clang"));
    let mut command = Command::new(compiler);
    command.args(["-include".into(), state.join("sc_rt.h").into_os_string()]);
    if Path::new(&source).file_stem().is_some_and(|s| s == "unity") {
        command.arg("-DSC_UNITY_SELF");
    }
    command.args(rest.iter().filter(|a| *a != "-pedantic-errors"));
    if clang {
        command.args(["-Wno-everything", "-ferror-limit=0", "-fno-caret-diagnostics"]);
    } else {
        command.args(["-w", "-Wno-narrowing", "-fmax-errors=0", "-fno-diagnostics-show-caret", "-fdiagnostics-column-unit=byte"]);
    }
    let first = command.stderr(Stdio::piped()).output().unwrap_or_else(|e| std::process::exit(failed(e)));
    if first.status.success() {
        let _ = std::io::stderr().write_all(&first.stderr);
        return 0;
    }
    repair(state, &mut command, &source, first)
}

fn failed(error: std::io::Error) -> i32 {
    eprintln!("cpp-trial: {error}");
    127
}

fn repair(state: &Path, command: &mut Command, source: &str, first: std::process::Output) -> i32 {
    let config: Config = serde_json::from_slice(&std::fs::read(state.join("config.json")).expect("the trial's settings")).unwrap();
    let plan: State = serde_json::from_slice(&std::fs::read(state.join("plan.json")).expect("the trial's plan")).unwrap();
    // One repair at a time: they share the headers and the list of dropped sites
    let lock = std::fs::File::create(state.join("lock")).unwrap();
    unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) };
    let list = state.join("dropped.json");
    let mut dropped: HashSet<u32> = std::fs::read(&list).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let project = Project::open(config);
    let mut output = first;
    // What was dropped since this file was first read may already have settled it
    if !dropped.is_empty() {
        output = command.output().unwrap();
        if output.status.success() {
            return 0;
        }
    }
    for round in 0..40 {
        let text = String::from_utf8_lossy(&output.stderr).to_string();
        let blamed = blame(&project, &plan, &dropped, &text);
        log(state, source, round, &text, &blamed);
        if blamed.is_empty() {
            break;
        }
        dropped.extend(blamed.iter().copied());
        std::fs::write(&list, serde_json::to_vec(&dropped).unwrap()).unwrap();
        for file in &plan.files {
            if blamed.iter().any(|b| (file.first_hit..file.first_hit + file.plan.hits).contains(b)) {
                project.rewrite(file, &dropped, true);
            }
        }
        output = command.output().unwrap();
        if output.status.success() {
            return 0;
        }
    }
    let _ = std::io::stderr().write_all(&output.stderr);
    // The last resort: the original file, unmeasured
    let (work, original) = (project.config.work.to_string_lossy().to_string(), project.config.original.to_string_lossy().to_string());
    let mut plain = Command::new(command.get_program());
    plain.args(command.get_args().map(|a| a.to_string_lossy().replace(&work, &original)));
    let saved = plain.stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    let word = if saved { "compiled as it was" } else { "failed" };
    let _ = std::fs::OpenOptions::new().create(true).append(true).open(state.join("failed.log")).and_then(|mut f| writeln!(f, "{word}: {source}"));
    if saved { 0 } else { output.status.code().unwrap_or(1) }
}

fn log(state: &Path, source: &str, round: usize, text: &str, blamed: &HashSet<u32>) {
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(state.join("repairs.log")) {
        let errors: Vec<&str> = text.lines().filter(|l| l.contains("error")).take(6).collect();
        let _ = writeln!(file, "{source} round {round}: dropped {}\n  {}", blamed.len(), errors.join("\n  "));
    }
}

/// The sites that the errors of a compile point at
fn blame(project: &Project, plan: &State, dropped: &HashSet<u32>, text: &str) -> HashSet<u32> {
    let work = std::fs::canonicalize(&project.config.work).unwrap_or(project.config.work.clone());
    let mut places: Vec<(bool, PathBuf, usize, usize)> = Vec::new();
    for line in text.lines() {
        // file:line:column: error: message
        let mut parts = line.splitn(4, ':');
        let (Some(file), Some(row), Some(column), Some(rest)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        let (Ok(row), Ok(column)) = (row.trim().parse(), column.trim().parse()) else { continue };
        let error = rest.contains("error");
        places.push((error, PathBuf::from(file), row, column));
    }
    let mut marks: HashMap<String, (String, Vec<(usize, usize, u32)>)> = HashMap::new();
    let mut found = HashSet::new();
    for (errors, level) in [(true, 0), (false, 0), (true, 1)] {
        for (_, path, row, column) in places.iter().filter(|p| p.0 == errors) {
            let path = std::fs::canonicalize(path).unwrap_or(path.clone());
            let Ok(name) = path.strip_prefix(&work) else { continue };
            let name = name.to_string_lossy().to_string();
            let Some(file) = plan.files.iter().find(|f| f.path == name) else { continue };
            let (text, marks) = marks.entry(name).or_insert_with(|| project.rewrite(file, dropped, false));
            let Some(line) = text.split_inclusive('\n').take(row - 1).map(str::len).reduce(|a, b| a + b).or(Some(0)) else { continue };
            let at = line + column - 1;
            let free = |m: &&(usize, usize, u32)| !dropped.contains(&m.2);
            let mut around: Vec<&(usize, usize, u32)> = marks.iter().filter(|m| m.0 <= at && at < m.1).filter(free).collect();
            around.sort_by_key(|m| m.1 - m.0);
            around.truncate(1);
            // Nothing around the error: what was added near it, then all of the file
            for lines in [0, 2, 8] {
                if !around.is_empty() {
                    break;
                }
                let from = text[..line].char_indices().rev().filter(|c| c.1 == '\n').nth(lines).map_or(0, |c| c.0);
                let to = text[line..].char_indices().filter(|c| c.1 == '\n').nth(lines).map_or(text.len(), |c| line + c.0);
                around = marks.iter().filter(|m| m.0 < to && m.1 > from).filter(free).collect();
            }
            if around.is_empty() && errors && level > 0 {
                around = marks.iter().filter(free).collect();
            }
            found.extend(around.iter().map(|m| m.2));
        }
        if !found.is_empty() {
            break;
        }
    }
    found
}
