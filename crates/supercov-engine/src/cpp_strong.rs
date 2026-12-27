//! The strong pass for C and C++: every mutant a plan runs, in the programs
//! the measured run built.
//!
//! A run measured for its mutants builds each of them into the project's own
//! programs, behind a switch (`cpp_mutants`), and writes down how it ran each
//! test (`Again`). So the pass builds nothing: it starts those programs with a
//! mutant on and only the tests that reached it (`cpp_judge`). Where the copy
//! holds another run's programs by now, the project is built and run once more.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cpp_evidence::Program;
use crate::cpp_project::{State, discover_cpp_files};
use crate::cpp_run::{InCopy, digests_of, state_of};
use crate::fault_fs as fs;
use crate::lifecycle::ProjectLock;
use crate::strong_driver::StrongPass;
use crate::strong_plan::Verdict;
use crate::workspace::{cached_workspace_path, canonicalize_simplified};

/// The file of a copy's state that says how its tests ran.
const AGAIN: &str = "tests.json";

/// What it takes to run a copy's tests again without building.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Again {
    pub(crate) command: Vec<String>,
    /// The project's sources and tests, as they were built.
    pub(crate) digests: BTreeMap<String, String>,
    /// The number in the copy of each mutant, by its file and its name in it.
    pub(crate) numbers: BTreeMap<String, BTreeMap<String, u32>>,
    pub(crate) programs: Vec<Program>,
}

impl Again {
    pub(crate) fn keep(&self, state: &State) -> Result<(), String> {
        state.keep_json(AGAIN, self)
    }

    /// What is built next is another's.
    pub(crate) fn forget(state: &State) {
        // fault-site: cpp-strong.forget
        let _ = fs::remove_file(state.0.join(AGAIN));
    }
}

#[derive(Deserialize)]
struct Plan {
    tests: Vec<PlanTest>,
    mutants: Vec<PlanMutant>,
}

#[derive(Deserialize)]
struct PlanTest {
    id: String,
}

#[derive(Deserialize)]
pub(crate) struct PlanMutant {
    pub(crate) id: String,
    pub(crate) file: String,
    pub(crate) index: usize,
    #[serde(default)]
    decided: Option<Value>,
    #[serde(default)]
    candidates: Vec<PlanCandidate>,
}

#[derive(Deserialize)]
struct PlanCandidate {
    test: usize,
}

/// The verdicts, as they are reached.
pub(crate) struct Results {
    file: Mutex<std::fs::File>,
    /// There once the pass was told to stop.
    stop: PathBuf,
}

impl Results {
    pub(crate) fn stopped(&self) -> bool {
        self.stop.exists()
    }

    /// Writes a verdict, unless the pass was told to stop: what a stop cut
    /// short says nothing.
    pub(crate) fn record(&self, id: &str, verdict: &Verdict) {
        if self.stopped() {
            return;
        }
        let mut line = serde_json::to_value(verdict).expect("plain data serializes");
        line["id"] = id.into();
        self.line(&line);
    }

    fn line(&self, line: &Value) {
        let mut file = self.file.lock().expect("the results");
        // fault-site: cpp-strong.results
        let _ = fs::write_all(&mut file, format!("{line}\n").as_bytes());
    }
}

/// A verdict without a test that reached it.
pub(crate) fn verdict(status: &str, reason: &str) -> Verdict {
    Verdict {
        status: status.into(),
        killed_by: None,
        tests: 0,
        duration_ms: 0,
        reason: Some(reason.into()),
    }
}

/// A mutant to run: its number in the copy, and the ids of its tests.
pub(crate) struct Work<'a> {
    pub(crate) mutant: &'a PlanMutant,
    pub(crate) number: u32,
    pub(crate) tests: Vec<&'a str>,
}

fn said(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

pub fn run_strong_cpp(pass: &StrongPass, diagnostics: &mut dyn Write) -> Result<i32, String> {
    let started = std::time::Instant::now();
    let _children = crate::child_signal_guard::ChildSignalGuard::install();
    let root = canonicalize_simplified(&pass.root).map_err(said(&pass.root))?;
    let (plan, results) = (&pass.strong.plan, &pass.strong.results);
    // fault-site: cpp-strong.plan
    let plan = fs::read(plan).map_err(said(plan))?;
    let plan = serde_json::from_slice::<Plan>(&plan).map_err(|error| format!("plan: {error}"))?;
    let mut options = std::fs::OpenOptions::new();
    // fault-site: cpp-strong.open
    let file = fs::open_with(options.create(true).append(true), results).map_err(said(results))?;
    let results = Results {
        file: Mutex::new(file),
        stop: results.with_file_name(crate::strong_driver::STOPPED_AT),
    };

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = format!("unix-ms-{}", now.map_or(0, |since| since.as_millis()));
    let mut lock =
        ProjectLock::acquire(&root, &pass.run_id, &now).map_err(|error| error.to_string())?;
    let judged = prepared(pass, &root, &lock, diagnostics).and_then(|(workspace, state, again)| {
        let mut work = Vec::new();
        for mutant in plan
            .mutants
            .iter()
            .filter(|mutant| mutant.decided.is_none())
        {
            let numbers = again.numbers.get(&mutant.file);
            let name = mutant.id.strip_prefix(&format!("{}:", mutant.file));
            match name.and_then(|name| numbers?.get(name)) {
                Some(number) => work.push(Work {
                    mutant,
                    number: *number,
                    tests: mutant
                        .candidates
                        .iter()
                        .filter_map(|candidate| Some(plan.tests.get(candidate.test)?.id.as_str()))
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                }),
                None => results.record(
                    &mutant.id,
                    &verdict("unviable", "the build has no such mutant"),
                ),
            }
        }
        let started = std::time::Instant::now();
        let runs = judge(pass, &workspace, &state, &again.programs, &work, &results)?;
        results.line(&json!({
            "summary": true,
            "mutants": work.len(),
            "runs": runs,
            "judgeMs": started.elapsed().as_millis() as u64,
        }));
        let _ = writeln!(
            diagnostics,
            "[supercov] ran {} mutant(s) of C and C++ in {runs} program run(s)",
            work.len()
        );
        Ok(())
    });
    let released = lock.release().map_err(|error| error.to_string());
    let _ = started;
    judged.and(released).map(|()| 0)
}

/// The copy with its programs built and what it takes to run them.
fn prepared(
    pass: &StrongPass,
    root: &Path,
    lock: &ProjectLock,
    diagnostics: &mut dyn Write,
) -> Result<(PathBuf, State, Again), String> {
    let workspace = cached_workspace_path(root, lock);
    let state = state_of(root, &workspace);
    let environment = std::env::vars().collect::<BTreeMap<_, _>>();
    let roots = crate::source_discovery::configured_source_roots(&environment);
    let files = discover_cpp_files(root, roots.is_some())?;
    let again = state.json::<Again>(AGAIN);
    let built = |program: &Program| {
        let path = Path::new(program.arguments.first().map_or("", String::as_str));
        path.components().count() < 2 || program.directory.join(path).exists()
    };
    if !again.programs.is_empty()
        && again.command == pass.command
        && again.digests == digests_of(root, &files)?
        && again.programs.iter().all(built)
    {
        return Ok((workspace, state, again));
    }
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let copy = InCopy {
        root,
        command: &pass.command,
        run_id: &pass.run_id,
        program: pass.watchdog_program.as_deref().unwrap_or(&program),
        lock,
        mutates: true,
        keeps_outputs: false,
    };
    let ran = copy.run(files, diagnostics, &std::cell::RefCell::new(None))?;
    let again = ran.state.json(AGAIN);
    Ok((ran.workspace, ran.state, again))
}

#[cfg(unix)]
use crate::cpp_judge::judge;

/// Not yet on Windows, where nothing is measured either.
#[cfg(not(unix))]
fn judge(
    _pass: &StrongPass,
    _workspace: &Path,
    _state: &State,
    _programs: &[Program],
    _work: &[Work],
    _results: &Results,
) -> Result<usize, String> {
    Err("Supercov does not run the mutants of C and C++ on this system yet".into())
}
