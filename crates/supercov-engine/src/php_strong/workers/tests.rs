//! The pass with a stand-in for PHP: the command only says where it is asked
//! for, and the test itself is the process that has a suite.
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::php_strong::run_within;
use crate::php_strong::schedule::Limits;
use crate::strong_driver::{STOPPED_AT, StrongPass, StrongRun};

const SOURCE: &str = "<?php\nfunction a($b)\n{\n    return $b + 1;\n}\n";

/// What the command of a pass is: it runs until it is told to end.
const COMMAND: &str = "printf %s \"$SUPERCOV_PHP_DRIVER\" > driver.new && mv driver.new driver
while [ ! -e ended ]; do sleep 0.02; done";

/// A project with one function, and a pass over some of its mutants.
struct Stage {
    pass: StrongPass,
    work: PathBuf,
    directory: PathBuf,
}

/// The first of its mutants, by their places in the list, each with its
/// candidates among `tests`.
fn stage(tests: &[&str], mutants: &[&[usize]]) -> Stage {
    stage_of(SOURCE, tests, mutants)
}

fn stage_of(source: &str, tests: &[&str], mutants: &[&[usize]]) -> Stage {
    let directory = tempfile::tempdir().unwrap().keep();
    let root = directory.join("project");
    let work = root.join(".supercov/strong/pass");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("composer.json"), "{}").unwrap();
    std::fs::write(root.join("src/a.php"), source).unwrap();
    let ids = crate::php_mutants::ids_of(&root, "src/a.php");
    let mutants = mutants.iter().zip(&ids).enumerate();
    let mutants = mutants.map(|(index, (candidates, id))| {
        let candidates = candidates.iter().map(|test| json!({ "test": test }));
        json!({
            "id": id,
            "file": "src/a.php",
            "index": index,
            "candidates": candidates.collect::<Vec<_>>(),
        })
    });
    let tests = tests
        .iter()
        .map(|test| json!({ "id": format!(".::{test}") }));
    let plan = json!({
        "tests": tests.collect::<Vec<_>>(),
        "mutants": mutants.collect::<Vec<_>>(),
    });
    std::fs::write(work.join("plan.json"), plan.to_string()).unwrap();
    let command = ["sh", "-c", COMMAND].map(str::to_owned).to_vec();
    Stage {
        pass: StrongPass {
            root,
            command,
            run_id: "run".to_owned(),
            watchdog_program: None,
            strong: StrongRun {
                plan: work.join("plan.json"),
                results: work.join("results.jsonl"),
            },
        },
        work,
        directory,
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

impl Stage {
    fn run(&self, workers: usize) -> (Result<i32, String>, String) {
        let limits = Limits {
            workers,
            turns: 1000,
            seconds: 1,
        };
        let mut said = Vec::new();
        let patience = Duration::from_millis(1500);
        let ran = run_within(&self.pass, limits, patience, &mut said);
        (ran, String::from_utf8(said).unwrap())
    }

    /// Runs the pass while `process` is what the command of each copy is.
    fn with(
        &self,
        workers: usize,
        process: impl Fn(usize, Process) + Sync,
    ) -> (String, Vec<Value>) {
        let (ran, said) = std::thread::scope(|scope| {
            let process = &process;
            let stand_in = |number: usize| {
                crate::threads::spawn_scoped(scope, move || {
                    let copy = self.work.join(format!("copy-{number}/project"));
                    let driver = wait_for(&copy.join("driver"));
                    process(
                        number,
                        Process {
                            copy: copy.clone(),
                            driver,
                        },
                    );
                    std::fs::write(copy.join("ended"), "").unwrap();
                })
            };
            // Each is joined when it is dropped, so all are kept until the end.
            let _running = (0..workers).map(stand_in).collect::<Vec<_>>();
            self.run(workers)
        });
        assert_eq!(ran, Ok(0));
        let results = std::fs::read_to_string(self.work.join("results.jsonl")).unwrap();
        let results = results
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        (said, results.collect())
    }
}

fn wait_for(file: &Path) -> String {
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            return text;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The command's process in one copy.
struct Process {
    copy: PathBuf,
    /// The port and the token.
    driver: String,
}

/// A connection of its.
struct Talker {
    from: BufReader<TcpStream>,
    lists: HashMap<u64, Vec<u64>>,
}

impl Process {
    fn connects(&self) -> TcpStream {
        let (port, _) = self.driver.split_once(':').unwrap();
        TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse().unwrap())).unwrap()
    }

    /// Says that it has these tests, each a class of its own.
    fn has(&self, tests: &[&str]) -> Talker {
        let (_, token) = self.driver.split_once(':').unwrap();
        let tests = tests.iter().enumerate();
        let tests = tests.map(|(class, name)| json!([name, "tests/a.php", class]));
        let mut talker = Talker {
            from: BufReader::new(self.connects()),
            lists: HashMap::new(),
        };
        talker.says(&json!({
            "token": token,
            "root": self.copy,
            "tests": tests.collect::<Vec<_>>(),
            "forks": true,
        }));
        talker
    }
}

impl Talker {
    fn says(&mut self, what: &Value) {
        let _ = writeln!(self.from.get_mut(), "{what}");
    }

    fn hears(&mut self) -> Option<Value> {
        let mut line = String::new();
        self.from.read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }

    /// The next job and its tests. `None` once there is no other.
    fn job(&mut self) -> Option<(Value, Vec<u64>)> {
        loop {
            let heard = self.hears()?;
            if heard.get("load").is_some() {
                self.says(&json!({ "loaded": [] }));
            } else if let Some(list) = heard["list"].as_u64() {
                let tests = heard["tests"].as_array().unwrap().iter();
                let tests = tests.map(|test| test.as_u64().unwrap()).collect();
                self.lists.insert(list, tests);
            } else if heard.get("job").is_some() {
                let tests = self.lists[&heard["tests"].as_u64().unwrap()].clone();
                return Some((heard, tests));
            } else {
                return None;
            }
        }
    }

    /// Answers with an outcome for the tests that ran and those that failed.
    fn answers(&mut self, outcome: &str, ran: &[u64], failed: &[u64]) {
        let times = ran.iter().map(|_| [1, 1, 1]).collect::<Vec<_>>();
        self.says(&json!({
            "outcome": outcome, "why": "said why", "ran": ran, "failed": failed,
            "times": times, "strict": true, "classes": [], "memory": 1, "ms": 1,
        }));
    }

    /// Every job from here on has its tests pass, but a mutant's with a
    /// `fails` among them fail there.
    fn does_the_rest(&mut self, fails: Option<u64>) {
        while let Some((job, tests)) = self.job() {
            let failing = tests.iter().position(|test| Some(*test) == fails);
            match failing.filter(|_| job["mutant"] != 0) {
                Some(at) => self.answers("failed", &tests[..=at], &tests[at..=at]),
                None => self.answers("passed", &tests, &[]),
            }
        }
    }
}

/// Each result's verdict, by the order of the plan's mutants.
fn verdicts(stage: &Stage, results: &[Value]) -> Vec<String> {
    let plan = std::fs::read(&stage.pass.strong.plan).unwrap();
    let plan = serde_json::from_slice::<Value>(&plan).unwrap();
    let mutants = plan["mutants"].as_array().unwrap().iter();
    let results = mutants.flat_map(|mutant| {
        let of_it = results.iter().filter(|result| result["id"] == mutant["id"]);
        of_it.map(|result| result["status"].as_str().unwrap().to_owned())
    });
    results.collect()
}

/// Those that ask and are not the process, or say nothing of use, are not
/// answered. The one that is has its mutants run all the same.
#[test]
fn only_the_command_s_own_process_is_given_work() {
    let stage = stage(&["one", "two"], &[&[0], &[1]]);
    let (_, results) = stage.with(1, |_, process| {
        let mut stranger = BufReader::new(process.connects());
        writeln!(stranger.get_mut(), "GET / HTTP/1.1").unwrap();
        assert_eq!(stranger.read_line(&mut String::new()).unwrap(), 0);
        let mut stranger = BufReader::new(process.connects());
        let hello = json!({ "token": "a", "root": "/", "tests": [], "forks": true });
        writeln!(stranger.get_mut(), "{hello}").unwrap();
        assert_eq!(stranger.read_line(&mut String::new()).unwrap(), 0);
        // One that says nothing is not waited for without an end.
        let mut stranger = BufReader::new(process.connects());
        assert_eq!(stranger.read_line(&mut String::new()).unwrap(), 0);
        process.has(&["two", "one"]).does_the_rest(Some(0));
        // The suite is known, and nothing is left to do with it.
        process.has(&["one", "two"]).does_the_rest(None);
    });
    assert_eq!(verdicts(&stage, &results), ["survived", "killed"]);
    assert_eq!(results[1]["reason"], "said why");
}

/// The plan's first candidates are those that ran the mutant's code.
#[test]
fn tests_the_plan_says_ran_the_code_are_told_of_first() {
    let stage = stage(&["one", "two"], &[&[1, 0]]);
    let file = &stage.pass.strong.plan;
    let mut plan = serde_json::from_slice::<Value>(&std::fs::read(file).unwrap()).unwrap();
    plan["mutants"][0]["ranIt"] = json!(1);
    std::fs::write(file, plan.to_string()).unwrap();
    let told = Mutex::new(Vec::new());
    let (_, results) = stage.with(1, |_, process| {
        let mut talker = process.has(&["one", "two"]);
        while let Some((job, tests)) = talker.job() {
            talker.answers("passed", &tests, &[]);
            told.lock().unwrap().push((job["mutant"] != 0, tests));
        }
    });
    assert_eq!(verdicts(&stage, &results), ["survived"]);
    let told = told.into_inner().unwrap();
    assert_eq!(told, [(false, vec![0, 1]), (true, vec![1, 0])]);
}

/// A process that is gone, or says something else, loses its job, which goes
/// to the next one: whether it is loading, about to be told, or at work.
#[test]
fn a_process_that_goes_loses_its_job() {
    let stage = stage(&["one"], &[&[0]]);
    let (_, results) = stage.with(1, |_, process| {
        // Gone as it is asked what it has loaded.
        drop(process.has(&["one"]));
        // Gone with a line unread, and one that is no answer.
        let mut talker = process.has(&["one"]);
        assert!(talker.job().is_some());
        talker.says(&json!("what?"));
        assert!(talker.job().is_none());
        // Gone as it is to load what the tests loaded.
        let mut talker = process.has(&["one"]);
        let (_, tests) = talker.job().unwrap();
        talker.answers("passed", &tests, &[]);
        assert!(talker.hears().unwrap().get("load").is_some());
        drop(talker);
        // One that ends with its job, which had been given out before.
        let mut talker = process.has(&["one"]);
        assert!(talker.job().is_some());
        talker.answers("died", &[], &[]);
        talker.does_the_rest(Some(0));
    });
    assert_eq!(verdicts(&stage, &results), ["killed"]);
}

/// A process that closes its end while something is on its way to it.
#[test]
fn a_connection_that_is_reset_is_one_that_is_gone() {
    let stage = stage(&["one"], &[&[0]]);
    let (_, results) = stage.with(1, |_, process| {
        let talker = process.has(&["one"]);
        // What it is told to load is there, and it goes without reading it.
        talker.from.get_ref().peek(&mut [0; 1]).unwrap();
        drop(talker);
        process.has(&["one"]).does_the_rest(None);
    });
    assert_eq!(verdicts(&stage, &results), ["survived"]);
}

/// What tests that failed beside others and pass alone ask for is that
/// nothing runs beside them again.
#[test]
fn tests_that_fail_beside_others_run_one_at_a_time() {
    let stage = stage(&["one", "two"], &[&[0], &[1]]);
    let beside = AtomicUsize::new(0);
    let (said, results) = stage.with(2, |_, process| {
        let mut talker = process.has(&["one", "two"]);
        let (_, tests) = talker.job().unwrap();
        beside.fetch_add(1, Ordering::SeqCst);
        while beside.load(Ordering::SeqCst) < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
        talker.answers("passed", &tests, &tests);
        talker.does_the_rest(None);
    });
    assert_eq!(verdicts(&stage, &results), ["survived", "survived"]);
    assert!(said.contains("the mutants ran one at a time"), "{said}");
}

/// Two suites of a command that share a test: a mutant survives once each of
/// its tests had its say, and is killed once.
#[test]
fn a_mutant_whose_tests_are_in_two_suites() {
    let stage = stage(&["one", "two"], &[&[0, 1], &[0, 1]]);
    let both = AtomicUsize::new(0);
    let (_, results) = stage.with(2, |number, process| {
        let mine: &[&str] = [&["one"][..], &["one", "two"]][number];
        let mut talker = process.has(mine);
        while let Some((job, tests)) = talker.job() {
            if job["mutant"] == 1 {
                // Both know of the mutant before one of them kills it.
                both.fetch_add(1, Ordering::SeqCst);
                while both.load(Ordering::SeqCst) < 2 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                talker.answers("failed", &tests[..1], &tests[..1]);
            } else {
                talker.answers("passed", &tests, &[]);
            }
        }
    });
    assert_eq!(verdicts(&stage, &results), ["killed", "survived"]);
}

/// The same where one suite runs after the other: what the first has said is
/// not asked of the second.
#[test]
fn a_mutant_whose_tests_are_in_one_suite_after_the_other() {
    let stage = stage(&["one", "two"], &[&[0, 1], &[0]]);
    let (_, results) = stage.with(1, |_, process| {
        process.has(&["one"]).does_the_rest(None);
        let mut talker = process.has(&["two"]);
        while let Some((job, tests)) = talker.job() {
            assert!(job["mutant"].as_u64() < Some(2));
            talker.answers("passed", &tests, &[]);
        }
    });
    assert_eq!(verdicts(&stage, &results), ["survived", "survived"]);
}

/// One suite passes with both mutants. In the other suite only the
/// second mutant makes its test fail twice.
#[test]
fn another_suite_passing_does_not_resolve_a_disagreement() {
    for pass_first in [true, false] {
        let stage = stage(&["one", "two"], &[&[0, 1], &[0, 1]]);
        let (_, results) = stage.with(1, |_, process| {
            if pass_first {
                process.has(&["one"]).does_the_rest(None);
            }
            let mut other = process.has(&["two"]);
            let mut failed = false;
            while let Some((job, tests)) = other.job() {
                if job["mutant"] == 2 || (job["mutant"] == 1 && !failed) {
                    failed |= job["mutant"] == 1;
                    other.answers("failed", &tests, &tests);
                } else {
                    other.answers("passed", &tests, &[]);
                }
            }
            if !pass_first {
                process.has(&["one"]).does_the_rest(None);
            }
        });
        assert_eq!(verdicts(&stage, &results), ["error", "killed"]);
    }
}

/// A mutant with a file of its own needs a process that has not loaded the
/// original: only the dependencies' classes are loaded before it, and one
/// that has the file by then starts again.
#[test]
fn a_mutant_with_a_file_of_its_own_comes_before_its_class_is_loaded() {
    const CLASS: &str =
        "<?php\nclass A\n{\n    public function a($b)\n    {\n        return $b + 1;\n    }\n}\n";
    for has_the_file in [false, true] {
        let stage = stage_of(CLASS, &["one"], &[&[0], &[0]]);
        let asked = std::sync::Mutex::new(Vec::new());
        let (_, results) = stage.with(1, |_, process| {
            let mut talker = process.has(&["one"]);
            let mut asked = asked.lock().unwrap();
            while let Some(heard) = talker.hears() {
                if let Some(classes) = heard.get("load") {
                    asked.push(format!("load {classes} of {}", heard["files"]));
                    let files = if has_the_file {
                        &["src/a.php"][..]
                    } else {
                        &[]
                    };
                    talker.says(&json!({ "loaded": files }));
                } else if heard.get("job").is_some() {
                    let file = std::fs::read_to_string(process.copy.join("src/a.php")).unwrap();
                    let own = file.contains("protected function a");
                    let (mutant, cold) = (&heard["mutant"], &heard["cold"]);
                    asked.push(format!("mutant {mutant}, own {own}, cold {cold}"));
                    talker.says(&json!({
                        "outcome": "passed", "why": "", "ran": [0], "failed": [],
                        "times": [[1, 1, 1]], "strict": true, "ms": 1,
                        "classes": { "A": false, "Theirs": true },
                    }));
                } else if heard.get("end").is_some() {
                    break;
                }
            }
        });
        assert_eq!(verdicts(&stage, &results), ["survived", "survived"]);
        let asked = asked.into_inner().unwrap();
        assert_eq!(
            asked,
            [
                "load [] of [\"src/a.php\"]".to_owned(),
                "mutant 0, own false, cold false".to_owned(),
                "load [\"Theirs\"] of [\"src/a.php\"]".to_owned(),
                format!("mutant 2, own true, cold {has_the_file}"),
                "load [\"A\",\"Theirs\"] of [\"src/a.php\"]".to_owned(),
                "mutant 1, own false, cold false".to_owned(),
            ]
        );
    }
}

/// Tests that fail without a mutant as well say nothing of one, a test that
/// the suite did not have before is nobody's, and a pass that is stopped
/// writes nothing more.
#[test]
fn what_a_pass_does_not_know_it_does_not_say() {
    let hopeless = stage(&["one", "two"], &[&[0], &[1]]);
    let (_, results) = hopeless.with(1, |_, process| {
        let mut talker = process.has(&["one", "two"]);
        while let Some((job, tests)) = talker.job() {
            if job["mutant"] == 0 {
                let failed = tests.iter().copied().filter(|test| *test == 0);
                talker.answers("passed", &tests, &failed.collect::<Vec<_>>());
            } else {
                talker.says(&json!({
                    "outcome": "timeout", "why": "", "ran": [1, -1], "failed": [-1],
                    "times": [[1, 1, 1]], "ms": 1, "classes": { "A": false },
                }));
            }
        }
    });
    assert_eq!(verdicts(&hopeless, &results), ["error", "timeout"]);
    let why = "its tests fail without a mutant as well";
    assert!(results.iter().any(|result| result["reason"] == why));

    for at_work in [true, false] {
        let stopped = stage(&["one"], &[&[0]]);
        let (_, results) = stopped.with(1, |_, process| {
            let mut talker = process.has(&["one"]);
            assert!(talker.job().is_some());
            std::fs::write(stopped.work.join(STOPPED_AT), "").unwrap();
            if at_work {
                assert!(talker.job().is_none());
            } else {
                talker.answers("passed", &[0], &[]);
                assert!(talker.job().is_none());
            }
        });
        assert_eq!(verdicts(&stopped, &results), [""; 0]);
    }
}

/// A mutant whose place has other code by now is not tested as another.
#[test]
fn a_file_that_changed_since_the_run_has_no_verdicts() {
    let stage = stage(&["one"], &[&[0]]);
    std::fs::write(
        stage.pass.root.join("src/a.php"),
        format!("{SOURCE}\n// b\n"),
    )
    .unwrap();
    let (_, results) = stage.with(1, |_, process| process.has(&["one"]).does_the_rest(None));
    assert_eq!(
        verdicts(&stage, &results),
        ["survived"],
        "it is where it was"
    );
    let stage = self::stage(&["one"], &[&[0]]);
    std::fs::write(
        stage.pass.root.join("src/a.php"),
        format!("<?php\n\n{SOURCE}"),
    )
    .unwrap();
    assert_eq!(stage.run(1).0, Ok(0));
    let results = std::fs::read_to_string(stage.work.join("results.jsonl")).unwrap();
    assert!(
        results.contains("the file changed since the run"),
        "{results}"
    );
}

/// What a plan needs before any test runs.
#[test]
fn a_pass_that_cannot_begin_says_so() {
    let mut nothing = stage(&[], &[]);
    assert_eq!(nothing.run(1), (Ok(0), String::new()));
    nothing.pass.command.clear();
    let (ran, _) = nothing.run(1);
    assert_eq!(ran, Err("test command must not be empty".to_owned()));
    let unreadable = stage(&[], &[]);
    std::fs::write(&unreadable.pass.strong.plan, "{").unwrap();
    assert!(unreadable.run(1).0.unwrap_err().contains("EOF"));
    let no_log = stage(&["one"], &[&[0]]);
    std::fs::create_dir(no_log.work.join("php-0.log")).unwrap();
    assert!(no_log.run(1).0.is_err());
}

/// How many tests run at once: what is asked for, if it is a number.
#[test]
fn as_many_processes_run_as_are_asked_for() {
    let jobs = |jobs: &'static str, workers: &'static str| {
        crate::php_strong::jobs(|name| match name {
            "SUPERCOV_STRONG_JOBS" => Some(jobs.to_owned()),
            _ => (!workers.is_empty()).then(|| workers.to_owned()),
        })
    };
    assert_eq!(jobs("3", "5"), 3);
    assert_eq!(jobs("many", "5"), 5);
    assert!(jobs("0", "") > 0);
}
