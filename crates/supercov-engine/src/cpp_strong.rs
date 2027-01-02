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
use crate::cpp_judge::judge;
use crate::cpp_project::{State, discover_cpp_files};
use crate::cpp_run::{InCopy, committed, digests_of, state_of};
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

    /// Whether these programs are what `command` runs of the project as it is
    /// `now`, and are still there.
    fn is_of(&self, command: &[String], now: &Result<BTreeMap<String, String>, String>) -> bool {
        let built = |program: &Program| {
            let path = Path::new(program.arguments.first().map_or("", String::as_str));
            path.components().count() < 2 || program.directory.join(path).exists()
        };
        !self.programs.is_empty()
            && self.command == command
            && now.as_ref() == Ok(&self.digests)
            && self.programs.iter().all(built)
    }

    /// What of `plan` there is to run. What the build has no such mutant for
    /// is not viable.
    fn work<'p>(&self, plan: &'p Plan, results: &Results) -> Vec<Work<'p>> {
        let undecided = plan.mutants.iter();
        let undecided = undecided.filter(|mutant| mutant.decided.is_none());
        let work = undecided.filter_map(|mutant| {
            let numbers = self.numbers.get(&mutant.file);
            let name = mutant.id.strip_prefix(&format!("{}:", mutant.file));
            let number = numbers
                .zip(name)
                .and_then(|(numbers, name)| numbers.get(name));
            let Some(number) = number else {
                let verdict = verdict("unviable", "the build has no such mutant");
                results.record(&mutant.id, &verdict);
                return None;
            };
            let candidates = mutant.candidates.iter();
            let tests = candidates.filter_map(|candidate| plan.tests.get(candidate.test));
            let tests = tests.map(|test| test.id.as_str()).collect::<BTreeSet<_>>();
            Some(Work {
                mutant,
                number: *number,
                tests: tests.into_iter().collect(),
            })
        });
        work.collect()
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
    /// Those a pass writes to `file`, which is at `path`.
    pub(crate) fn to(file: std::fs::File, path: &Path) -> Self {
        Self {
            file: Mutex::new(file),
            stop: path.with_file_name(crate::strong_driver::STOPPED_AT),
        }
    }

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
    let _children = crate::child_signal_guard::ChildSignalGuard::install();
    let root = canonicalize_simplified(&pass.root).map_err(said(&pass.root))?;
    let (plan, results) = (&pass.strong.plan, &pass.strong.results);
    // fault-site: cpp-strong.plan
    let plan = fs::read(plan).map_err(said(plan))?;
    let plan = serde_json::from_slice::<Plan>(&plan).map_err(|error| format!("plan: {error}"))?;
    let mut options = std::fs::OpenOptions::new();
    // fault-site: cpp-strong.open
    let file = fs::open_with(options.create(true).append(true), results).map_err(said(results))?;
    let results = Results::to(file, results);

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = format!("unix-ms-{}", now.map_or(0, |since| since.as_millis()));
    let mut lock =
        ProjectLock::acquire(&root, &pass.run_id, &now).map_err(|error| error.to_string())?;
    let judged = prepared(pass, &root, &lock, diagnostics).map(|(workspace, state, again)| {
        let work = again.work(&plan, &results);
        let started = std::time::Instant::now();
        let runs = judge(pass, &workspace, &state, &again.programs, &work, &results);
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
    });
    let released = lock.release().map_err(|error| error.to_string());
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
    if again.is_of(&pass.command, &digests_of(root, &files)) {
        return Ok((workspace, state, again));
    }
    let program = std::env::current_exe().unwrap_or_default();
    let copy = InCopy {
        root,
        command: &pass.command,
        run_id: &pass.run_id,
        program: pass.watchdog_program.as_deref().unwrap_or(&program),
        lock,
        mutates: true,
        keeps_outputs: false,
    };
    let ran = copy.run(
        files,
        &committed(root),
        diagnostics,
        &std::cell::RefCell::new(None),
    )?;
    ran.state.forget_evidence(root);
    let again = ran.state.json(AGAIN);
    Ok((ran.workspace, ran.state, again))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn again(program: &str) -> Again {
        Again {
            command: vec!["make".into()],
            digests: BTreeMap::from([("a.c".to_owned(), "1".to_owned())]),
            numbers: BTreeMap::from([("a.c".to_owned(), BTreeMap::from([("1:2".to_owned(), 7)]))]),
            programs: vec![Program {
                arguments: if program.is_empty() {
                    Vec::new()
                } else {
                    vec![program.into()]
                },
                directory: std::env::temp_dir(),
                ..Program::default()
            }],
        }
    }

    #[test]
    fn programs_are_run_again_while_they_are_of_the_project_as_it_is() {
        let now = Ok(again("").digests);
        let command = ["make".to_owned()];
        for (program, is) in [("", true), ("w_test", true), (".", true), ("./none", false)] {
            assert_eq!(again(program).is_of(&command, &now), is, "{program}");
        }
        assert!(!Again::default().is_of(&command, &now));
        assert!(!again("").is_of(&["ctest".into()], &now));
        assert!(!again("").is_of(&command, &Err("a.c: gone".into())));
        assert!(!again("").is_of(&command, &Ok(BTreeMap::new())));
        let there = std::env::current_exe().unwrap();
        assert!(again(&there.to_string_lossy()).is_of(&command, &now));
    }

    #[test]
    fn a_plan_s_mutants_are_run_where_the_build_has_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("results");
        let results = Results::to(std::fs::File::create(&path).unwrap(), &path);
        let plan = json!({
            "tests": [{"id": "b"}, {"id": "a"}],
            "mutants": [
                {"id": "a.c:1:2", "file": "a.c", "index": 0,
                 "candidates": [{"test": 0}, {"test": 1}, {"test": 0}, {"test": 9}]},
                {"id": "a.c:9:9", "file": "a.c", "index": 1},
                {"id": "b.c:1:2", "file": "b.c", "index": 2},
                {"id": "odd", "file": "a.c", "index": 3},
                {"id": "a.c:1:2", "file": "a.c", "index": 4, "decided": {}},
            ],
        });
        let plan = serde_json::from_value::<Plan>(plan).unwrap();
        let work = again("").work(&plan, &results);
        assert_eq!(work.len(), 1);
        assert_eq!((work[0].number, &work[0].tests[..]), (7, &["a", "b"][..]));
        let read = || std::fs::read_to_string(&path).unwrap();
        assert_eq!(read().matches("the build has no such mutant").count(), 3);
        // What a stop cut short says nothing.
        std::fs::write(&results.stop, "").unwrap();
        let before = read();
        results.record("a.c:1:2", &verdict("survived", ""));
        assert_eq!(read(), before);
    }

    #[test]
    fn a_pass_that_cannot_begin_says_so() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let run = |project: &Path, plan: &str| {
            std::fs::write(root.join("plan"), plan).unwrap();
            let pass = StrongPass {
                root: project.to_owned(),
                command: vec!["make".into()],
                run_id: "run-1".into(),
                watchdog_program: None,
                strong: crate::strong_driver::StrongRun {
                    plan: root.join("plan"),
                    results: root.join("results"),
                },
            };
            run_strong_cpp(&pass, &mut Vec::new()).unwrap_err()
        };
        let none = r#"{"tests": [], "mutants": []}"#;
        assert!(run(&root.join("gone"), none).contains("gone"));
        assert!(run(root, "{").starts_with("plan: "));
        // Where the run's lock would be is a file.
        std::fs::write(root.join(".supercov"), "").unwrap();
        assert!(run(root, none).contains(".supercov"));
    }
}
