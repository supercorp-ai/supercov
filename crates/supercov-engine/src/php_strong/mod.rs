//! The strong pass for PHP (`docs/design/php-mutation.md`): every mutant a
//! plan names, run by the project's own command in copies of the project.
//!
//! Each copy has the mutants in its sources, behind switches
//! (`crate::php_mutants::schemata`), and a process of its own that stops
//! where PHPUnit would begin with the tests. From then on it does what it is
//! told here, a job after another, each in a fork of the loaded suite. Which
//! job comes next, and what one says, is `schedule`'s to decide; `workers`
//! talks to the processes.

mod schedule;
mod workers;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use self::schedule::{Finding, Found, Limits, Wanted};
use self::workers::{Sessions, Worker};
use crate::fault_fs as fs;
use crate::php_mutants::Mutated;
use crate::php_project::PhpFiles;
use crate::php_workspace::Purpose;
use crate::strong_driver::{MUTANT_HIT_LIMIT, STOPPED_AT, StrongPass};
use crate::workspace::canonicalize_simplified;

/// The turns of loops a test may take beyond 20 times what it takes without
/// a mutant.
const TURNS: u64 = 1_000_000;

/// How much longer than a job may take its process is waited for.
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Plan {
    tests: Vec<PlanTest>,
    mutants: Vec<PlanMutant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanTest {
    id: String,
    #[serde(default)]
    duration_ms: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanMutant {
    id: String,
    file: String,
    index: usize,
    #[serde(default)]
    decided: Option<Value>,
    #[serde(default)]
    candidates: Vec<PlanCandidate>,
    #[serde(default)]
    ran_it: usize,
}

#[derive(Deserialize)]
struct PlanCandidate {
    test: usize,
    #[serde(default)]
    reason: String,
}

/// A mutant to run.
struct Mutant {
    id: String,
    /// Its number where the active mutant is asked for.
    number: u32,
    /// The file it is in, by its place among the pass's, and its own there.
    file: usize,
    index: usize,
    /// Whether no switch holds it: the file is another with it.
    alone: bool,
    before_tests: bool,
    /// The ids of its candidates.
    candidates: BTreeSet<String>,
    /// Those that did not run its code themselves, as far as the run knows.
    others: BTreeSet<String>,
}

/// One pass over a plan's PHP mutants.
struct Pass<'p> {
    request: &'p StrongPass,
    files: PhpFiles,
    durations: HashMap<String, f64>,
    limits: Limits,
    patience: Duration,
    mutated: Vec<Mutated>,
    mutants: Vec<Mutant>,
    /// What the suites so far say of each.
    judged: Mutex<BTreeMap<usize, Judged>>,
    results: Mutex<std::fs::File>,
    /// How many jobs of each kind there were, and how long they took.
    spent: Mutex<BTreeMap<&'static str, (u64, u64)>>,
}

/// What the suites so far say of a mutant.
#[derive(Default)]
struct Judged {
    /// The candidates that had their say.
    had: BTreeSet<String>,
    tests: u64,
    ms: u64,
    survives: bool,
    inconsistent: bool,
    why: Option<String>,
    written: bool,
}

fn failed(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

/// How many processes run tests at once: a variable's, or every CPU.
fn jobs(variable: impl Fn(&str) -> Option<String>) -> usize {
    ["SUPERCOV_STRONG_JOBS", "SUPERCOV_STRONG_WORKERS"]
        .into_iter()
        .filter_map(|name| variable(name)?.parse().ok())
        .find(|jobs| *jobs > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, std::num::NonZero::get))
}

/// Runs the plan's PHP mutants, and writes a verdict for each beside it.
pub fn run_strong_php(request: &StrongPass, diagnostics: &mut dyn Write) -> Result<i32, String> {
    let workers = jobs(|name| std::env::var(name).ok());
    let turns = std::env::var(MUTANT_HIT_LIMIT).ok();
    let limits = Limits {
        workers,
        turns: turns.unwrap_or_default().parse().unwrap_or(TURNS),
        seconds: 600,
    };
    run_within(request, limits, PATIENCE, diagnostics)
}

fn run_within(
    request: &StrongPass,
    mut limits: Limits,
    patience: Duration,
    diagnostics: &mut dyn Write,
) -> Result<i32, String> {
    let started = Instant::now();
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    // A signal that stops Supercov stops every process the pass started.
    let _guard = crate::child_signal_guard::ChildSignalGuard::install();
    let plan = &request.strong.plan;
    // fault-site: php-strong.plan
    let plan: Plan = fs::read(plan)
        .map_err(failed(plan))
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    let results = &request.strong.results;
    // fault-site: php-strong.results
    let results = fs::open_with(&options, results).map_err(failed(results))?;
    let asked = &request.root;
    // fault-site: php-strong.root
    let root = canonicalize_simplified(asked).map_err(failed(asked))?;
    let files = crate::php_run::files_of_a_pass(&root, &request.command)?;
    let planned = plan.tests.iter().filter_map(|test| test.duration_ms);
    limits.seconds += (planned.sum::<f64>() / 50.0) as u64;
    let mut pass = Pass {
        request,
        files,
        durations: HashMap::new(),
        limits,
        patience,
        mutated: Vec::new(),
        mutants: Vec::new(),
        judged: Mutex::default(),
        results: Mutex::new(results),
        spent: Mutex::default(),
    };
    for test in &plan.tests {
        let duration = test.duration_ms.unwrap_or_default();
        pass.durations.insert(test.id.clone(), duration);
    }
    let undecided = plan
        .mutants
        .iter()
        .filter(|mutant| mutant.decided.is_none());
    let undecided = undecided.collect::<Vec<_>>();
    pass.read(&root, &plan, &undecided);
    if !pass.mutants.is_empty() {
        pass.run(&root, diagnostics)?;
    }
    pass.finish(started);
    Ok(0)
}

impl Pass<'_> {
    /// Whether the pass was told to stop: from then on it judges nothing.
    fn stopped(&self) -> bool {
        let results = &self.request.strong.results;
        results.with_file_name(STOPPED_AT).exists()
    }

    /// Lists the plan's mutants again, and notes those that are what they
    /// were, with their files.
    fn read(&mut self, root: &Path, plan: &Plan, undecided: &[&PlanMutant]) {
        let mut wanted = BTreeMap::<String, BTreeMap<usize, String>>::new();
        for mutant in undecided {
            let file = wanted.entry(mutant.file.clone()).or_default();
            file.insert(mutant.index, mutant.id.clone());
        }
        let mutated = crate::php_mutants::mutated(root, &self.files.sources, &wanted);
        let places = mutated.iter().enumerate();
        let places = places.map(|(at, file)| (file.file.as_str(), (at, file)));
        let places = places.collect::<HashMap<_, _>>();
        for mutant in undecided {
            let there = places.get(mutant.file.as_str());
            let there = there.and_then(|(at, file)| {
                let number = file.numbers.get(&mutant.index);
                number.map(|number| (*at, file, number))
            });
            let Some((file, mutated, number)) = there else {
                let why = "the file changed since the run: measure it again";
                self.write(&mutant.id, "error", None, (0, 0), Some(why));
                continue;
            };
            let ids = |candidates: &[PlanCandidate]| {
                let tests = candidates.iter();
                let tests = tests.filter_map(|candidate| plan.tests.get(candidate.test));
                tests.map(|test| test.id.clone()).collect::<BTreeSet<_>>()
            };
            let ran_it = mutant.ran_it.min(mutant.candidates.len());
            self.mutants.push(Mutant {
                id: mutant.id.clone(),
                number: *number,
                file,
                index: mutant.index,
                alone: mutated.is_alone(mutant.index),
                before_tests: mutant
                    .candidates
                    .iter()
                    .any(|candidate| candidate.reason == "unattributed"),
                candidates: ids(&mutant.candidates),
                others: ids(&mutant.candidates[ran_it..]),
            });
        }
        drop(places);
        self.mutated = mutated;
    }

    fn run(&self, root: &Path, diagnostics: &mut dyn Write) -> Result<(), String> {
        let work = self.request.strong.results.with_file_name("");
        let count = self.limits.workers.min(self.mutants.len());
        let numbers = (0..count).collect::<Vec<_>>();
        let workers = crate::threads::parallel_map(&numbers, |number| {
            let (workspace, places) = crate::php_run::copy_for_a_pass(
                root,
                &work.join(format!("copy-{number}")),
                &self.files,
            )?;
            let files = self.mutated.iter();
            let files = files.map(|file| (file.file.clone(), file.within(&workspace)));
            let files = files.collect::<Vec<_>>();
            crate::php_workspace::furnish(
                root,
                &workspace,
                &self.files,
                &files,
                Purpose::Mutants,
                &places,
            )?;
            Ok(Worker {
                number: *number,
                workspace,
                places,
                log: work.join(format!("php-{number}.log")),
            })
        });
        let workers = workers.into_iter().collect::<Result<Vec<_>, String>>()?;
        let alone = self.mutants.iter().filter(|mutant| mutant.alone);
        let _ = writeln!(
            diagnostics,
            "[supercov] strong pass: {} PHP mutant(s) in {} file(s), {} with a file of their own, in {count} process(es)",
            self.mutants.len(),
            self.mutated.len(),
            alone.count(),
        );
        let sessions = Sessions::default();
        let done = std::thread::scope(|scope| {
            let threads = workers
                .iter()
                .map(|worker| crate::threads::spawn_scoped(scope, || worker.work(self, &sessions)));
            let threads = threads.collect::<Vec<_>>();
            let joined = threads
                .into_iter()
                .map(|thread| thread.join().unwrap_or_else(crate::threads::rethrow));
            joined.collect::<Vec<_>>()
        });
        if sessions.one_at_a_time() {
            let _ = writeln!(
                diagnostics,
                "[supercov] some tests fail while others run beside them: the mutants ran one at a time"
            );
        }
        done.into_iter().collect()
    }

    /// How long a test took when the run was measured, in milliseconds.
    fn expected(&self, test: &str) -> f64 {
        self.durations.get(test).copied().unwrap_or_default()
    }

    /// The mutants a suite with these tests can say something of.
    fn wanted(&self, tests: &[String]) -> Vec<Wanted> {
        let places = tests.iter().enumerate();
        let places = places
            .map(|(at, test)| (test, at))
            .collect::<HashMap<_, _>>();
        let judged = self.judged.lock().expect("judged");
        let written = |mutant: &usize| judged.get(mutant).is_some_and(|judged| judged.written);
        let mutants = self.mutants.iter().enumerate();
        mutants
            .filter(|(mutant, _)| !written(mutant))
            .map(|(mutant, of)| Wanted {
                mutant,
                own_file: of.alone,
                before_tests: of.before_tests,
                candidates: {
                    let there = of.candidates.iter();
                    there.filter_map(|test| places.get(test).copied()).collect()
                },
                others: {
                    let there = of.others.iter();
                    there.filter_map(|test| places.get(test).copied()).collect()
                },
            })
            .filter(|wanted| !wanted.candidates.is_empty())
            .collect()
    }

    fn number(&self, mutant: usize) -> u32 {
        self.mutants[mutant].number
    }

    /// The file a mutant is in and its text with it in the copy `workspace`,
    /// where no switch holds it.
    fn alone(&self, mutant: usize, workspace: &Path) -> Option<(&str, Vec<u8>)> {
        let mutant = &self.mutants[mutant];
        let file = &self.mutated[mutant.file];
        let text = file.alone_within(mutant.index, workspace)?;
        Some((&file.file, text))
    }

    fn with_own_files(&self) -> BTreeSet<&str> {
        let own = self.mutants.iter().filter(|mutant| mutant.alone);
        let files = own.map(|mutant| self.mutated[mutant.file].file.as_str());
        files.collect()
    }

    /// Takes in what a suite with these tests says, and writes what is known
    /// by that.
    fn judge(&self, tests: &[String], found: Vec<Found>) {
        let mut all = self.judged.lock().expect("judged");
        for Found {
            mutant,
            finding,
            tests: ran,
            ms,
        } in found
        {
            let of = &self.mutants[mutant];
            let judged = all.entry(mutant).or_default();
            if judged.written {
                continue;
            }
            judged.tests += ran;
            judged.ms += ms;
            let cost = (judged.tests, judged.ms);
            let verdict = match finding {
                Finding::Killed { by, why } => {
                    let by = by.map(|test| tests[test].as_str());
                    Some(("killed", by, Some(why).filter(|why| !why.is_empty())))
                }
                Finding::Timeout { why } => Some(("timeout", None, Some(why))),
                Finding::Survived => {
                    judged.survives = true;
                    None
                }
                Finding::Inconsistent => {
                    // A different suite can still kill this mutant. Passing
                    // that suite cannot resolve the conflicting runs.
                    judged.inconsistent = true;
                    None
                }
                Finding::Nothing { why } => {
                    judged.why = Some(why);
                    None
                }
            };
            if let Some((status, by, why)) = verdict {
                judged.written = true;
                self.write(&of.id, status, by, cost, why.as_deref());
                continue;
            }
            judged.had.extend(
                tests
                    .iter()
                    .filter(|test| of.candidates.contains(*test))
                    .cloned(),
            );
            if judged.had == of.candidates {
                judged.written = true;
                self.settle(of, judged);
            }
        }
    }

    /// Writes what comes of a mutant that no test failed for.
    fn settle(&self, mutant: &Mutant, judged: &Judged) {
        let cost = (judged.tests, judged.ms);
        if judged.inconsistent {
            let why = "the same test did not fail twice with the mutant";
            self.write(&mutant.id, "error", None, cost, Some(why));
        } else if judged.survives {
            self.write(&mutant.id, "survived", None, cost, None);
        } else {
            self.write(&mutant.id, "error", None, cost, judged.why.as_deref());
        }
    }

    fn spent(&self, on: &'static str, ms: u64) {
        let mut spent = self.spent.lock().expect("spent");
        let (jobs, all) = spent.entry(on).or_default();
        *jobs += 1;
        *all += ms;
    }

    fn write(
        &self,
        id: &str,
        status: &str,
        killed_by: Option<&str>,
        (tests, ms): (u64, u64),
        reason: Option<&str>,
    ) {
        if self.stopped() {
            return;
        }
        let line = json!({
            "id": id,
            "status": status,
            "killedBy": killed_by,
            "tests": tests,
            "durationMs": ms,
            "reason": reason,
        });
        let mut results = self.results.lock().expect("results");
        let _ = fs::write_all(&mut results, format!("{line}\n").as_bytes());
    }

    /// Writes of each mutant left that nothing could be said, and what the
    /// pass did.
    fn finish(&self, started: Instant) {
        let mut all = std::mem::take(&mut *self.judged.lock().expect("judged"));
        for (at, mutant) in self.mutants.iter().enumerate() {
            let mut judged = all.remove(&at).unwrap_or_default();
            if judged.written {
                continue;
            }
            // Some of its tests passed, and nobody ran the others.
            judged.survives = false;
            let missing =
                "some of its tests did not run: the command's output is in the pass's php-0.log";
            judged.why.get_or_insert_with(|| missing.to_owned());
            self.settle(mutant, &judged);
        }
        let summary = json!({
            "summary": true,
            "driver": "php",
            "durationMs": started.elapsed().as_millis() as u64,
            "mutants": self.mutants.len(),
            // How many jobs of each kind there were, and their milliseconds.
            "spent": *self.spent.lock().expect("spent"),
        });
        let mut results = self.results.lock().expect("results");
        let _ = fs::write_all(&mut results, format!("{summary}\n").as_bytes());
    }
}
