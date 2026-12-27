//! What the tests of one compiled program say of its mutants.
//!
//! Every test file first runs once without a mutant: which of its tests can be
//! used here, how long they take, and how long they are silent. Then each
//! mutant's candidate tests run, those of a file at once and the cheapest file
//! first, and the whole of those files before a mutant counts as a survivor:
//! a test that does not reach a change can still see what it left behind.
//!
//! What only the load of the machine may have caused is tried again with little
//! else going on, and what a test catches that has failed for no reason has to
//! hold five times in new processes, where five runs without the mutant pass.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};

use crate::dart_project::{resolve, text_of};
use crate::dart_runners::{Ended, Outcome, Row, Runners, Size};
use crate::dart_strong::{PlanMutant, PlanTest, Program, Results, verdict};
use crate::fault_fs as fs;
use crate::strong_plan::Verdict;

/// What is to be judged, and by what.
pub(crate) struct Trial<'a> {
    pub program: &'a Program<'a>,
    pub tests: &'a [PlanTest],
    /// Each with its number in the program.
    pub mutants: &'a [(usize, &'a PlanMutant)],
    pub command: &'a [String],
    pub results: &'a Results,
}

/// What it took, for whoever studies a pass.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Counts {
    pub baseline_ms: u64,
    pub mutants_ms: u64,
    pub doubts_ms: u64,
    pub jobs: u64,
    pub processes: usize,
    pub confirmed: usize,
    pub taken_back: usize,
    pub in_new_processes: usize,
    /// Tests that cannot be used here, and those that failed for no reason.
    pub broken: Vec<String>,
    pub unreliable: Vec<String>,
}

impl Counts {
    pub fn add(&mut self, other: Self) {
        self.baseline_ms += other.baseline_ms;
        self.mutants_ms += other.mutants_ms;
        self.doubts_ms += other.doubts_ms;
        self.jobs += other.jobs;
        self.processes += other.processes;
        self.confirmed += other.confirmed;
        self.taken_back += other.taken_back;
        self.in_new_processes += other.in_new_processes;
        self.broken.extend(other.broken);
        self.unreliable.extend(other.unreliable);
    }
}

/// The most a job may turn without a mutant, and what it may turn beyond ten
/// times that with one.
const ENDLESS: u64 = 0x7f_ffff_ffff_ffff;
const MORE: u64 = 1_000_000;

/// How long a first run of a test file may take, in milliseconds.
const FIRST: u64 = 120_000;

/// Up to when a test that took much longer than without a mutant is not in
/// doubt, in microseconds.
const QUICK: u64 = 250_000;

/// How often a doubtful catch has to hold, and how often a mutant's catches
/// are looked at before it is given up on.
const TIMES: usize = 5;
const TURNS: usize = 8;

/// A test file of the program.
struct TestFile {
    path: String,
    /// The tests of the plan it has, and how many it has that did not pass.
    planned: Vec<usize>,
    /// How long a test may do nothing before it fails by itself, in
    /// milliseconds, where that is known.
    limit: Option<u64>,
    /// Whether its tests may depend on the garbage collector's work.
    collecting: bool,
    /// What the first run said.
    first: OnceLock<Result<First, Ended>>,
    /// The tests that see what the garbage collector did.
    weak: Mutex<BTreeSet<i64>>,
    /// The tests during which code with a switch ran in an isolate or a
    /// program that they or the code under test started.
    starting: OnceLock<Result<BTreeSet<i64>, Ended>>,
}

/// What a run without a mutant said of a file.
#[derive(Debug, Default)]
struct First {
    /// The tests that can be used, by their numbers in the file.
    numbers: Vec<i64>,
    micros: BTreeMap<i64, u64>,
    whole: u64,
    loops: u64,
    turns: u64,
    quiet: u64,
    /// The tests that wait for real time, or for anything outside.
    waits: BTreeSet<i64>,
    /// The numbers of each of the plan's tests, and the other way around.
    of: BTreeMap<usize, Vec<i64>>,
    planned: BTreeMap<i64, usize>,
    /// Whether every test that was asked for can be used.
    all: bool,
    problem: Option<String>,
}

impl First {
    /// How long `numbers` took, in microseconds: the file's own time without
    /// that of its other tests.
    fn usual(&self, numbers: &[i64]) -> u64 {
        let asked = numbers.iter().collect::<BTreeSet<_>>();
        let others = self.micros.iter();
        let others = others.filter(|(number, _)| !asked.contains(number));
        self.whole
            .saturating_sub(others.map(|(_, micros)| micros).sum())
    }
}

/// What caught a mutant: a file, the tests that ran (all, where that is none),
/// and the one that failed.
#[derive(Debug, Clone)]
struct Catch {
    file: usize,
    numbers: Option<Vec<i64>>,
    own: Option<i64>,
    outcome: Outcome,
    /// Whether how busy the machine was may have caused it.
    doubtful: bool,
    confirmed: bool,
}

/// A mutant while it is judged.
struct Case<'a> {
    number: usize,
    mutant: &'a PlanMutant,
    /// The files whose tests run its code, the cheapest first, each with those
    /// tests: all, where that is none.
    files: Vec<(usize, Option<Vec<usize>>)>,
    caught: Option<Catch>,
    /// Tests whose catch did not hold.
    excluded: BTreeSet<(usize, i64)>,
    /// Whether tests that run its code cannot be used here.
    unusable: Option<String>,
    tests: u64,
    micros: u64,
}

impl Case<'_> {
    /// The tests to run of those in `numbers`, or of all of `file`.
    fn usable(
        &self,
        file: usize,
        first: &First,
        numbers: Option<Vec<i64>>,
        without: &BTreeSet<i64>,
    ) -> Option<Vec<i64>> {
        let keep =
            |number: &i64| !self.excluded.contains(&(file, *number)) && !without.contains(number);
        if numbers.as_ref().unwrap_or(&first.numbers).iter().all(keep) {
            return numbers;
        }
        let numbers = numbers.unwrap_or_else(|| first.numbers.clone());
        Some(numbers.into_iter().filter(keep).collect())
    }
}

/// Lets only so many through at a time.
struct Gate {
    free: Mutex<usize>,
    left: Condvar,
}

impl Gate {
    fn new(free: usize) -> Self {
        Self {
            free: Mutex::new(free),
            left: Condvar::new(),
        }
    }

    fn enter(&self) -> impl Drop + '_ {
        struct Inside<'g>(&'g Gate);
        impl Drop for Inside<'_> {
            fn drop(&mut self) {
                *self.0.free.lock().expect("the gate") += 1;
                self.0.left.notify_one();
            }
        }
        let free = self.free.lock().expect("the gate");
        let full = |free: &mut usize| *free == 0;
        *self.left.wait_while(free, full).expect("the gate") -= 1;
        Inside(self)
    }
}

/// What is asked for once, however many ask.
type Once<K> = Mutex<HashMap<K, Arc<OnceLock<Result<bool, Ended>>>>>;

fn once<K: std::hash::Hash + Eq>(
    asked: &Once<K>,
    key: K,
    ask: impl FnOnce() -> Result<bool, Ended>,
) -> Result<bool, Ended> {
    let answer = Arc::clone(
        asked
            .lock()
            .expect("what was asked")
            .entry(key)
            .or_default(),
    );
    answer.get_or_init(ask).clone()
}

type Selected = (usize, Option<Vec<i64>>);

struct Judge<'a> {
    trial: &'a Trial<'a>,
    files: Vec<TestFile>,
    runners: Runners,
    /// Programs that run by themselves, up to half as many as there are cores.
    apart: Gate,
    valid: Once<Selected>,
    steady: Once<Selected>,
    /// Tests that failed with a change and then passed with it, or failed
    /// without one.
    unreliable: Mutex<BTreeSet<(usize, i64)>>,
    counts: Mutex<Counts>,
}

/// Runs `work` for each of `items`, with up to `workers` at once.
fn each<T: Send>(workers: usize, items: Vec<T>, work: impl Fn(T) + Sync) {
    let workers = workers.min(items.len());
    let queue = Mutex::new(VecDeque::from(items));
    let next = || queue.lock().expect("what is left").pop_front();
    crate::threads::run_workers(workers, || {
        while let Some(item) = next() {
            work(item);
        }
    });
}

/// How many cores the pass may keep busy.
fn cores() -> usize {
    crate::go_strong::workers()
}

/// Whether `source`, the file at `path`, or one of the package that it names
/// by its path, mentions the garbage collector's work.
fn collects(root: &Path, path: &str, source: &str, seen: &mut BTreeSet<String>) -> bool {
    let words = ["WeakReference", "Finalizer", "forceGC"];
    if words.iter().any(|word| source.contains(word)) {
        return true;
    }
    let directory = path.rsplit_once('/').map_or("", |(outer, _)| outer);
    let named = source.lines().filter_map(|line| {
        let words = ["import ", "export ", "part "];
        let rest = words.iter().find_map(|word| line.strip_prefix(word))?;
        let name = rest.trim_start().strip_prefix(['\'', '"'])?;
        let (name, _) = name.split_once(['\'', '"'])?;
        (name.ends_with(".dart") && !name.contains(':')).then(|| resolve(directory, name))?
    });
    named.collect::<Vec<_>>().into_iter().any(|other| {
        seen.insert(other.clone()) && collects(root, &other, &text_of(&root.join(&other)), seen)
    })
}

impl<'a> Judge<'a> {
    fn new(trial: &'a Trial<'a>) -> Result<Self, String> {
        let program = trial.program;
        let settings = text_of(&program.directory.join("dart_test.yaml"));
        let words = ["timeout", "include"];
        let changed = trial
            .command
            .iter()
            .any(|word| word.starts_with("--timeout"))
            || words.iter().any(|word| settings.contains(word));
        let files = program.files.iter().map(|path| {
            let source = text_of(&program.root.join(path));
            let limit = !changed && !source.contains("@Timeout");
            let planned = trial.tests.iter().enumerate();
            let planned = planned
                .filter(|(_, test)| test.runnable && test.file.as_ref() == Some(path))
                .map(|(place, _)| place);
            TestFile {
                path: path.clone(),
                planned: planned.collect(),
                limit: limit.then_some(30_000),
                collecting: collects(
                    program.root,
                    path,
                    &source,
                    &mut BTreeSet::from([path.clone()]),
                ),
                first: OnceLock::new(),
                weak: Mutex::default(),
                starting: OnceLock::new(),
            }
        });
        let cores = cores();
        // An engine of Flutter's keeps one core busy, as all of a process run
        // on one thread.
        let (processes, width, each) = if program.flutter {
            (cores, 1, 1.0)
        } else {
            (1, cores, cores as f64)
        };
        let size = Size {
            processes,
            width,
            most: 64,
            each,
            cores,
        };
        Ok(Self {
            trial,
            files: files.collect(),
            runners: start(program, (&program.main, 0), size, &trial.results.stop, None)?,
            apart: Gate::new((cores / 2).max(1)),
            valid: Mutex::default(),
            steady: Mutex::default(),
            unreliable: Mutex::default(),
            counts: Mutex::default(),
        })
    }

    fn count(&self, change: impl FnOnce(&mut Counts)) {
        change(&mut self.counts.lock().expect("the counts"));
    }

    fn run(&self, runners: &Runners, data: Value) -> Result<Outcome, Ended> {
        self.count(|counts| counts.jobs += 1);
        runners.run(data)
    }

    /// The first run of a file, once it is there.
    fn first(&self, file: usize) -> Result<&First, Ended> {
        self.files[file].first.wait().as_ref().map_err(Clone::clone)
    }

    /// A job of `mutant`, 0 for none, for tests of `file`.
    fn job(&self, file: usize, first: &First, mutant: usize, numbers: &[i64]) -> Value {
        let own = |most: u64| {
            if mutant == 0 {
                ENDLESS
            } else {
                most * 10 + MORE
            }
        };
        json!({
            "file": file,
            "mutant": mutant,
            "tests": numbers,
            "loops": own(first.loops),
            "turns": own(first.turns),
            "wall": first.usual(numbers) / 1000 * 5 + 5000,
            "patience": if mutant == 0 { 600 } else { (first.quiet * 10).max(10) },
            "limit": self.files[file].limit,
        })
    }

    fn weak(&self, file: usize) -> BTreeSet<i64> {
        self.files[file].weak.lock().expect("the weak").clone()
    }

    /// Runs a file without a mutant.
    fn prepare(&self, file: usize) -> Result<First, Ended> {
        let of = &self.files[file];
        let names = of
            .planned
            .iter()
            .map(|test| self.trial.tests[*test].name.as_str());
        let names = names.collect::<Vec<_>>();
        let data = json!({
            "file": file,
            "mutant": 0,
            "names": names,
            "loops": ENDLESS,
            "turns": ENDLESS,
            "wall": FIRST,
            "patience": 600,
            "limit": of.limit,
        });
        let passed = |outcome: &Outcome| {
            let rows = outcome.ran.iter();
            rows.filter(|(number, _, passed, ..)| *number >= 0 && *passed)
                .count()
        };
        // Each of the plan's names is of one test or more.
        let known = |outcome: &Outcome| {
            let ran = outcome.ran.iter().filter(|(.., passed, _, _, _)| *passed);
            let ran = ran
                .map(|(_, name, ..)| name.as_str())
                .collect::<BTreeSet<_>>();
            names.iter().filter(|name| ran.contains(*name)).count()
        };
        let complete =
            |outcome: &Outcome| known(outcome) == names.len() || passed(outcome) >= names.len();
        let mut outcome = self.run(&self.runners, data.clone())?;
        // All files start at once, which can make a test fail that measures
        // time. The better of two runs counts, and what such a test catches is
        // in doubt.
        if !complete(&outcome) || !outcome.passed() {
            let second = self.run(&self.runners, data)?;
            if passed(&second) > passed(&outcome) {
                let failed = outcome.ran.iter().filter(|row| !row.2 && row.0 >= 0);
                let failed = failed.map(|row| (file, row.0));
                self.unreliable.lock().expect("those").extend(failed);
                outcome = second;
            }
        }
        let mut first = First {
            whole: outcome.micros,
            loops: outcome.loops,
            turns: outcome.turns,
            quiet: outcome.quiet,
            all: complete(&outcome),
            ..First::default()
        };
        let mut weak = BTreeSet::new();
        let mut named = BTreeMap::<&str, Vec<i64>>::new();
        for (number, name, passed, micros, waits, collected) in &outcome.ran {
            if *waits {
                first.waits.insert(*number);
            }
            if *collected || of.collecting {
                weak.insert(*number);
            }
            if !passed {
                let broken = format!("{}: {name}", of.path);
                self.count(|counts| counts.broken.push(broken));
            } else if *number >= 0 {
                first.numbers.push(*number);
                first.micros.insert(*number, *micros);
                named.entry(name).or_default().push(*number);
            }
        }
        *of.weak.lock().expect("the weak") = weak;
        // Names that are made anew each time are matched by their order.
        let known = known(&outcome);
        let ordered = known < names.len() && first.numbers.len() == names.len();
        for (place, test) in of.planned.iter().enumerate() {
            let numbers = if ordered {
                Some(vec![first.numbers[place]])
            } else {
                named.get(names[place]).cloned()
            };
            for number in numbers.iter().flatten() {
                first.planned.insert(*number, *test);
            }
            if let Some(numbers) = numbers {
                first.of.insert(*test, numbers);
            }
        }
        if !first.all {
            let said = outcome.message.or(outcome.failed).unwrap_or_default();
            first.problem = Some(format!("{}: {said}", outcome.outcome));
        }
        Ok(first)
    }

    /// Whether tests pass without a mutant.
    fn passes(&self, file: usize, numbers: Option<&Vec<i64>>) -> Result<bool, Ended> {
        let first = self.first(file)?;
        let numbers = match numbers {
            // All of them have just passed together.
            None if first.all => return Ok(true),
            None => &first.numbers,
            Some(numbers) => numbers,
        };
        once(&self.valid, (file, Some(numbers.clone())), || {
            let outcome = self.run(&self.runners, self.job(file, first, 0, numbers))?;
            Ok(outcome.passed())
        })
    }

    /// The program of a mutant that is not in the shared one.
    fn own(&self, case: &Case) -> Option<&Path> {
        self.trial
            .program
            .own
            .get(&case.number)
            .map(std::path::PathBuf::as_path)
    }

    /// Starts a process for one mutant: with its own program, or with it also
    /// on in what the code under test starts.
    fn alone(&self, case: &Case) -> Result<Runners, Ended> {
        let program = self.trial.program;
        let (dill, mutant) = match self.own(case) {
            Some(own) => (own, 0),
            None => (program.main.as_path(), case.number),
        };
        self.count(|counts| counts.processes += 1);
        let stop = &self.trial.results.stop;
        start(program, (dill, mutant), Size::ONE, stop, None).map_err(Ended::Broken)
    }

    /// Runs tests with a mutant, and says whether they catch it.
    fn kills(
        &self,
        runners: &Runners,
        file: usize,
        numbers: Option<Vec<i64>>,
        case: (usize, &mut Tally),
    ) -> Result<Option<Catch>, Ended> {
        let first = self.first(file)?;
        let (mutant, tally) = case;
        let asked = numbers.as_ref().unwrap_or(&first.numbers);
        let outcome = self.run(runners, self.job(file, first, mutant, asked))?;
        tally.tests += outcome.ran.iter().filter(|row| row.0 >= 0).count() as u64;
        tally.micros += outcome.micros;
        if outcome.passed() || !self.passes(file, numbers.as_ref())? {
            return Ok(None);
        }
        // Other jobs alone can make a test fail that waits for real time or
        // for something outside it, or that ends much later than it normally
        // does.
        let row = outcome.ran.iter().rev().find(|row| !row.2);
        if let Some((number, .., true)) = row {
            self.files[file]
                .weak
                .lock()
                .expect("the weak")
                .insert(*number);
        }
        let doubtful = match row {
            _ if outcome.outcome != "failed" => outcome.outcome != "loop",
            None => !first.waits.is_empty(),
            Some((number, _, _, micros, ..)) => {
                let usual = first.micros.get(number).copied().unwrap_or_default();
                first.waits.contains(number) || *micros > QUICK.max(2 * usual)
            }
        };
        let own = row.map(|row| row.0);
        Ok(Some(Catch {
            file,
            numbers,
            own: own.filter(|own| *own >= 0 && outcome.outcome == "failed"),
            outcome,
            doubtful,
            confirmed: false,
        }))
    }

    /// The tests of a file that reach a mutant, or none for all of them, also
    /// where the others would add little.
    fn select(&self, first: &First, tests: Option<&Vec<usize>>) -> Option<Vec<i64>> {
        let numbers = tests?
            .iter()
            .filter_map(|test| first.of.get(test))
            .flatten();
        let chosen = numbers.copied().collect::<BTreeSet<_>>();
        let time = chosen.iter().filter_map(|number| first.micros.get(number));
        let most = chosen.len() == first.numbers.len()
            || time.sum::<u64>() as f64 > first.whole as f64 * 0.7;
        (!most).then(|| chosen.into_iter().collect())
    }

    /// Runs a mutant's tests until one catches it.
    fn decide(&self, case: &mut Case) -> Result<(), Ended> {
        let own = self.own(case).is_some();
        let mut tally = Tally::default();
        let caught = self.decide_in(case, own, &mut tally);
        case.tests += tally.tests;
        case.micros += tally.micros;
        case.caught = caught?;
        if case.caught.is_some() || own || !self.trial.program.isolates().exists() {
            return Ok(());
        }
        // Its code may have run where only a process of its own has it on.
        let mut tally = Tally::default();
        let caught = self.decide_beyond(case, &mut tally);
        case.tests += tally.tests;
        case.micros += tally.micros;
        case.caught = caught?;
        Ok(())
    }

    /// Which tests of a file start isolates or programs that run code with a
    /// switch: each by itself, in a process where nothing else runs.
    fn starting(&self, file: usize) -> Result<&BTreeSet<i64>, Ended> {
        let find = || {
            let first = self.first(file)?;
            let program = self.trial.program;
            let note = program.work.join(format!("isolates-{file}"));
            let inside = self.apart.enter();
            let stop = &self.trial.results.stop;
            let runners = start(program, (&program.main, 0), Size::ONE, stop, Some(&note))
                .map_err(Ended::Broken)?;
            let mut starting = BTreeSet::new();
            let mut before = None;
            for number in &first.numbers {
                self.run(&runners, self.job(file, first, 0, &[*number]))?;
                if note.exists() {
                    // What the one before left running may say so only now.
                    starting.extend(before.into_iter().chain([*number]));
                    // fault-site: dart-judge.starting.remove
                    fs::remove_file(&note).map_err(|error| Ended::Broken(error.to_string()))?;
                }
                before = Some(*number);
            }
            drop(runners);
            drop(inside);
            Ok(starting)
        };
        let starting = self.files[file].starting.get_or_init(find);
        starting.as_ref().map_err(Clone::clone)
    }

    /// Runs those of a mutant's tests that start isolates and programs, with
    /// the mutant on in these too.
    fn decide_beyond(&self, case: &Case, tally: &mut Tally) -> Result<Option<Catch>, Ended> {
        let mut left = Vec::new();
        for (file, tests) in &case.files {
            let first = self.first(*file)?;
            let starting = self.starting(*file)?;
            let chosen = self.select(first, tests.as_ref());
            let mut chosen = chosen.unwrap_or_else(|| first.numbers.clone());
            chosen.retain(|number| starting.contains(number));
            let numbers = case.usable(*file, first, Some(chosen), &BTreeSet::new());
            if numbers.as_ref().is_some_and(|numbers| !numbers.is_empty()) {
                left.push((*file, numbers));
            }
        }
        if left.is_empty() {
            return Ok(None);
        }
        let inside = self.apart.enter();
        let runners = self.alone(case)?;
        let mut caught = None;
        for (file, numbers) in left {
            caught = self.kills(&runners, file, numbers, (case.number, tally))?;
            if caught.is_some() {
                break;
            }
        }
        drop(runners);
        drop(inside);
        Ok(caught)
    }

    fn decide_in(
        &self,
        case: &mut Case,
        alone: bool,
        tally: &mut Tally,
    ) -> Result<Option<Catch>, Ended> {
        let inside = alone.then(|| self.apart.enter());
        let started = alone.then(|| self.alone(case)).transpose()?;
        let runners = started.as_ref().unwrap_or(&self.runners);
        let caught = self.tries(case, runners, tally);
        drop(started);
        drop(inside);
        caught
    }

    fn tries(
        &self,
        case: &mut Case,
        runners: &Runners,
        tally: &mut Tally,
    ) -> Result<Option<Catch>, Ended> {
        let number = case.number;
        let nothing = BTreeSet::new();
        let mut parts = Vec::new();
        for (file, tests) in case.files.clone() {
            let first = self.first(file)?;
            let missing = tests.as_ref().map_or(!first.all, |tests| {
                tests.iter().any(|test| !first.of.contains_key(test))
            });
            if missing && case.unusable.is_none() {
                let said = first.problem.clone().unwrap_or_default();
                case.unusable = Some(format!("{}: {said}", self.files[file].path));
            }
            let chosen = self.select(first, tests.as_ref());
            let chosen = case.usable(file, first, chosen, &nothing);
            let weak = self.weak(file);
            if chosen.is_none() && !weak.is_empty() {
                // All of them once, and not first without those that see the
                // garbage collector's work, unless it is one of those that
                // fails.
                let caught = self.kills(runners, file, None, (number, tally))?;
                match caught {
                    None => continue,
                    Some(caught) if !caught.own.is_some_and(|own| weak.contains(&own)) => {
                        return Ok(Some(caught));
                    }
                    Some(_) => {}
                }
            }
            let numbers = case.usable(file, first, chosen, &weak);
            if numbers.is_some() {
                parts.push(file);
            }
            if numbers.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            if let Some(caught) = self.kills(runners, file, numbers, (number, tally))? {
                return Ok(Some(caught));
            }
        }
        for file in parts {
            let numbers = case.usable(file, self.first(file)?, None, &nothing);
            if let Some(caught) = self.kills(runners, file, numbers, (number, tally))? {
                return Ok(Some(caught));
            }
        }
        Ok(None)
    }

    /// Whether the test that caught a mutant is one that has failed for no
    /// reason, or may.
    fn shaky(&self, case: &Case) -> bool {
        let Some((file, own)) = case
            .caught
            .as_ref()
            .and_then(|caught| Some((caught.file, caught.own?)))
        else {
            return false;
        };
        self.weak(file).contains(&own)
            || self
                .unreliable
                .lock()
                .expect("those")
                .contains(&(file, own))
    }

    /// Runs a job some times, one after another, each time in a process that
    /// has done nothing before, which is what the project's own test command
    /// gives a test file. None when not every run comes out as expected.
    fn always(
        &self,
        case: Option<&Case>,
        data: &Value,
        times: usize,
        passing: bool,
    ) -> Result<Option<Outcome>, Ended> {
        let mut last = None;
        for _ in 0..times {
            // Not all in the same one: a test that expects the garbage
            // collector to have run can fail there from the third time on.
            let inside = self.apart.enter();
            let program = self.trial.program;
            let runners = match case {
                Some(case) => self.alone(case)?,
                None => {
                    let stop = &self.trial.results.stop;
                    start(program, (&program.main, 0), Size::ONE, stop, None)
                        .map_err(Ended::Broken)?
                }
            };
            let outcome = self.run(&runners, data.clone())?;
            drop(runners);
            drop(inside);
            if outcome.passed() != passing {
                return Ok(None);
            }
            // An endless loop is not a matter of luck.
            let sure = !passing && outcome.outcome != "failed";
            last = Some(outcome);
            if sure {
                break;
            }
        }
        Ok(last)
    }

    /// What catches a mutant a second time, if anything: first only the test
    /// that failed, then the list it was in. Alone, a test can fail without any
    /// change, when it needs what an earlier one left behind.
    fn repeated(
        &self,
        case: &mut Case,
        caught: &Catch,
        strict: bool,
        (alone, list): (bool, bool),
    ) -> Result<Option<Outcome>, Ended> {
        let file = caught.file;
        let first = self.first(file)?;
        // What comes after the test that failed does not matter.
        let before = match caught.own {
            Some(own) if strict => {
                let all = caught.numbers.as_ref().unwrap_or(&first.numbers);
                Some(
                    all.iter()
                        .copied()
                        .filter(|number| *number <= own)
                        .collect(),
                )
            }
            _ => caught.numbers.clone(),
        };
        let mut tries = Vec::new();
        if let Some(own) = caught.own.filter(|_| alone) {
            tries.push(Some(vec![own]));
        }
        let single = before.as_ref().is_some_and(|before| before.len() == 1);
        if list && (caught.own.is_none() || !single || !alone) {
            tries.push(before);
        }
        for numbers in tries {
            let asked = numbers.as_ref().unwrap_or(&first.numbers);
            let data = self.job(file, first, case.number, asked);
            let outcome = if strict {
                self.count(|counts| counts.in_new_processes += 1);
                self.always(Some(case), &data, TIMES, false)?
            } else if self.own(case).is_some() {
                self.always(Some(case), &data, 1, false)?
            } else {
                Some(self.run(&self.runners, data)?).filter(|outcome| !outcome.passed())
            };
            let Some(outcome) = outcome else {
                continue;
            };
            case.tests += outcome.ran.len() as u64;
            let fine = if strict && outcome.outcome == "failed" {
                once(&self.steady, (file, Some(asked.clone())), || {
                    let data = self.job(file, first, 0, asked);
                    Ok(self.always(None, &data, TIMES, true)?.is_some())
                })?
            } else {
                self.passes(file, numbers.as_ref())?
            };
            if fine {
                return Ok(Some(outcome));
            }
        }
        Ok(None)
    }

    /// Notes that a catch held, with how it came out now.
    fn confirm(&self, case: &mut Case, mut caught: Catch, outcome: Outcome) {
        self.count(|counts| counts.confirmed += 1);
        if outcome.outcome == "failed" {
            let ran = outcome.ran.iter().rev().find(|row| !row.2 && row.0 >= 0);
            caught.own = ran.map(|row| row.0).or(caught.own);
            caught.outcome = outcome;
        }
        case.caught = Some(caught);
    }

    /// Tries a catch again, and the mutant's other tests where it does not
    /// hold.
    fn again(&self, case: &mut Case, strict: bool) -> Result<(), Ended> {
        let Some(mut caught) = case.caught.clone() else {
            return Ok(());
        };
        if let Some(outcome) = self.repeated(case, &caught, strict, (true, true))? {
            // No answer until the time limit has to happen in a new process
            // too.
            caught.confirmed = strict || outcome.outcome != "late";
            self.confirm(case, caught, outcome);
            return Ok(());
        }
        self.count(|counts| counts.taken_back += 1);
        if let Some(own) = caught.own {
            self.unreliable
                .lock()
                .expect("those")
                .insert((caught.file, own));
            if strict {
                case.excluded.insert((caught.file, own));
            }
        }
        case.caught = None;
        self.decide(case)
    }

    /// Looks at what is left in doubt of a mutant until nothing is. Where a
    /// catch does not hold with its test alone, the others decide first: to
    /// repeat all tests up to that one can take minutes.
    fn settle(&self, case: &mut Case) -> Result<(), Ended> {
        let mut aside = Vec::new();
        for _ in 0..TURNS {
            let shaky = self.shaky(case);
            let Some(caught) = case.caught.clone().filter(|caught| !caught.confirmed) else {
                break;
            };
            let own = caught
                .own
                .filter(|own| !self.weak(caught.file).contains(own));
            let Some(own) = own else {
                self.again(case, true)?;
                continue;
            };
            if shaky {
                if let Some(outcome) = self.repeated(case, &caught, true, (true, false))? {
                    let caught = Catch {
                        confirmed: true,
                        ..caught
                    };
                    self.confirm(case, caught, outcome);
                    break;
                }
                case.excluded.insert((caught.file, own));
                aside.push(caught);
                case.caught = None;
                self.decide(case)?;
            } else if caught.doubtful {
                self.again(case, false)?;
            } else {
                case.caught = Some(Catch {
                    confirmed: true,
                    ..caught
                });
            }
        }
        if case.caught.as_ref().is_some_and(|caught| caught.confirmed) {
            return Ok(());
        }
        case.caught = None;
        for caught in aside {
            if let Some(outcome) = self.repeated(case, &caught, true, (false, true))? {
                let caught = Catch {
                    confirmed: true,
                    ..caught
                };
                self.confirm(case, caught, outcome);
                return Ok(());
            }
            self.count(|counts| counts.taken_back += 1);
        }
        Ok(())
    }

    /// What is known of a mutant now.
    fn verdict(&self, case: &Case) -> Verdict {
        let Some(caught) = &case.caught else {
            let status = if case.unusable.is_some() {
                "error"
            } else {
                "survived"
            };
            let reason = case.unusable.as_ref().map(|said| {
                format!("tests that run its code do not pass by themselves here ({said})")
            });
            return Verdict {
                tests: case.tests,
                duration_ms: case.micros / 1000,
                ..verdict(status, reason)
            };
        };
        let path = &self.files[caught.file].path;
        let outcome = &caught.outcome;
        let killed = outcome.outcome == "failed" || outcome.outcome == "crash";
        let first = self.first(caught.file).ok();
        let test = first.zip(caught.own);
        let test = test.and_then(|(first, own)| first.planned.get(&own));
        let said = match outcome.outcome.as_str() {
            "failed" => outcome.message.clone().unwrap_or_default(),
            "crash" => outcome.message.clone().unwrap_or_default(),
            "loop" => "it goes on without an end".into(),
            "stuck" => "its tests wait for what no longer happens".into(),
            _ => "its tests took far longer than without it".into(),
        };
        let said = said.chars().take(300).collect::<String>();
        Verdict {
            status: if killed { "killed" } else { "timeout" }.into(),
            killed_by: test.map(|test| self.trial.tests[*test].id.clone()),
            tests: case.tests,
            duration_ms: case.micros / 1000,
            reason: Some(if test.is_some() {
                said
            } else {
                format!("{path}: {said}")
            }),
        }
    }

    fn cases(&self) -> Vec<Mutex<Case<'a>>> {
        let places = self.files.iter().enumerate();
        let places = places.map(|(place, file)| (file.path.as_str(), place));
        let places = places.collect::<BTreeMap<_, _>>();
        let cases = self.trial.mutants.iter().map(|(number, mutant)| {
            let mut files = Vec::<(usize, Option<Vec<usize>>)>::new();
            for candidate in &mutant.candidates {
                let file = self.trial.tests.get(candidate.test);
                let file = file.and_then(|test| places.get(test.file.as_deref()?));
                let Some(file) = file else {
                    continue;
                };
                match files.iter_mut().find(|(other, _)| other == file) {
                    Some((_, tests)) => tests
                        .as_mut()
                        .expect("none is whole yet")
                        .push(candidate.test),
                    None => files.push((*file, Some(vec![candidate.test]))),
                }
            }
            for file in mutant
                .whole_files
                .iter()
                .filter_map(|file| places.get(file.as_str()))
            {
                match files.iter_mut().find(|(other, _)| other == file) {
                    Some((_, tests)) => *tests = None,
                    None => files.push((*file, None)),
                }
            }
            let cost = |tests: &Option<Vec<usize>>, file: usize| {
                let tests = tests.as_ref().unwrap_or(&self.files[file].planned).iter();
                tests
                    .map(|test| self.trial.tests[*test].duration_ms.unwrap_or(1))
                    .sum::<u64>()
            };
            files.sort_by_key(|(file, tests)| cost(tests, *file));
            Mutex::new(Case {
                number: *number,
                mutant,
                files,
                caught: None,
                excluded: BTreeSet::new(),
                unusable: None,
                tests: 0,
                micros: 0,
            })
        });
        cases.collect()
    }

    /// Judges every mutant.
    fn judge(&self) -> BTreeMap<usize, Verdict> {
        let begun = Instant::now();
        let cases = self.cases();
        // Each waits for its tests, which others work on.
        let many = (cores() * 2).max(64);
        let broken = Mutex::new(BTreeMap::new());
        let note = |case: &Case, done: Result<(), Ended>| match done {
            Ok(()) => {}
            // Told to stop, the pass does not know.
            Err(Ended::Stopped) => {
                let mut broken = broken.lock().expect("the broken");
                broken.insert(case.number, None);
            }
            Err(Ended::Broken(why)) => {
                let mut broken = broken.lock().expect("the broken");
                broken.insert(case.number, Some(verdict("error", Some(why))));
            }
        };
        let all = |filter: &(dyn Fn(&Case) -> bool + Sync),
                   work: &(dyn Fn(&mut Case) -> Result<(), Ended> + Sync)| {
            each(many, cases.iter().collect(), |case| {
                let mut case = case.lock().expect("a case");
                let known = broken
                    .lock()
                    .expect("the broken")
                    .contains_key(&case.number);
                if !known && filter(&case) {
                    let done = work(&mut case);
                    note(&case, done);
                }
            });
        };
        let files = (0..self.files.len()).collect::<Vec<_>>();
        std::thread::scope(|scope| {
            let first = crate::threads::spawn_scoped(scope, || {
                each(many, files, |file| {
                    let _ = self.files[file].first.set(self.prepare(file));
                });
                self.count(|counts| counts.baseline_ms = begun.elapsed().as_millis() as u64);
            });
            all(&|_| true, &|case| {
                self.decide(case)?;
                // What is in doubt is known at the end.
                let doubtful = case.caught.as_ref().is_some_and(|caught| caught.doubtful);
                if !doubtful && !self.shaky(case) {
                    self.trial
                        .results
                        .record(&case.mutant.id, &self.verdict(case));
                }
                Ok(())
            });
            first.join().unwrap_or_else(crate::threads::rethrow);
        });
        let decided = Instant::now();
        self.runners.calm();
        self.control(&cases, many);
        let doubtful = |case: &Case| case.caught.as_ref().is_some_and(|caught| caught.doubtful);
        all(&|case| doubtful(case) && !self.shaky(case), &|case| {
            self.again(case, false)
        });
        let unsettled = |case: &Case| {
            let confirmed = case.caught.as_ref().is_none_or(|caught| caught.confirmed);
            !confirmed && doubtful(case) || self.shaky(case)
        };
        all(&unsettled, &|case| {
            if let Some(caught) = &mut case.caught {
                caught.confirmed = false;
            }
            self.settle(case)
        });
        self.count(|counts| {
            counts.mutants_ms = (decided - begun).as_millis() as u64;
            counts.doubts_ms = decided.elapsed().as_millis() as u64;
            counts.processes += self.runners.started();
            let unreliable = self.unreliable.lock().expect("those");
            let named = unreliable
                .iter()
                .map(|(file, number)| self.name(*file, *number));
            counts.unreliable = named.collect();
        });
        let mut broken = broken.into_inner().expect("the broken");
        let cases = cases
            .into_iter()
            .map(|case| case.into_inner().expect("a case"));
        cases
            .filter_map(|case| {
                let known = broken.remove(&case.number);
                let verdict = known.unwrap_or_else(|| Some(self.verdict(&case)));
                Some((case.number, verdict?))
            })
            .collect()
    }

    fn name(&self, file: usize, number: i64) -> String {
        let first = self.first(file).ok();
        let test = first.and_then(|first| first.planned.get(&number));
        let name = test.map_or("?", |test| &self.trial.tests[*test].name);
        format!("{}: {name}", self.files[file].path)
    }

    /// Runs the tests that caught something without a change: one can begin to
    /// fail once a process has been used for a while. Slow tests only when they
    /// are in doubt anyway.
    fn control(&self, cases: &[Mutex<Case>], many: usize) {
        let mut killers = BTreeMap::<usize, BTreeSet<i64>>::new();
        for case in cases {
            let case = case.lock().expect("a case");
            if self.shaky(&case) {
                continue;
            }
            let Some((caught, own)) = case
                .caught
                .as_ref()
                .and_then(|caught| Some((caught, caught.own?)))
            else {
                continue;
            };
            let first = self.first(caught.file).ok();
            let usual = first.and_then(|first| first.micros.get(&own));
            if caught.doubtful || usual.is_none_or(|usual| *usual < QUICK) {
                killers.entry(caught.file).or_default().insert(own);
            }
        }
        each(many, killers.into_iter().collect(), |(file, numbers)| {
            let Ok(first) = self.first(file) else {
                return;
            };
            let numbers = numbers.into_iter().collect::<Vec<_>>();
            let data = self.job(file, first, 0, &numbers);
            let Ok(outcome) = self.run(&self.runners, data) else {
                return;
            };
            let failed = |row: &&Row| !row.2 && numbers.contains(&row.0);
            let failed = outcome.ran.iter().filter(failed).map(|row| (file, row.0));
            self.unreliable.lock().expect("those").extend(failed);
        });
    }
}

/// What a mutant's runs came to.
#[derive(Default)]
struct Tally {
    tests: u64,
    micros: u64,
}

/// Starts processes of `dill`, a program with the same tests as `program`.
/// `note` is the file they say of isolates in, if not the pass's own.
fn start(
    program: &Program,
    (dill, mutant): (&Path, usize),
    size: Size,
    stop: &Path,
    note: Option<&Path>,
) -> Result<Runners, String> {
    let mut command = program.command(dill, mutant)?;
    if let Some(note) = note {
        command.env("SUPERCOV_ISOLATES", note);
    }
    let words = command.get_args().map(std::ffi::OsStr::to_owned);
    let words = words.collect::<Vec<_>>();
    let name = command.get_program().to_owned();
    let directory = program.directory.clone();
    let environment = command
        .get_envs()
        .map(|(name, value)| (name.to_owned(), value.map(std::ffi::OsStr::to_owned)))
        .collect::<Vec<_>>();
    let start = move || {
        let mut command = std::process::Command::new(&name);
        command.args(&words).current_dir(&directory);
        for (name, value) in &environment {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        Ok(command)
    };
    Runners::start(size, Box::new(start), stop, &program.log())
}

/// Judges the mutants of a program: a verdict for each, by its number, but for
/// those a stop left undecided.
pub(crate) fn judge(trial: &Trial) -> (BTreeMap<usize, Verdict>, Counts) {
    if trial.mutants.is_empty() {
        return Default::default();
    }
    match Judge::new(trial) {
        Ok(judge) => {
            let verdicts = judge.judge();
            let counts = judge.counts.into_inner().expect("the counts");
            (verdicts, counts)
        }
        Err(why) => {
            let broken = verdict("error", Some(why));
            let numbers = trial.mutants.iter().map(|(number, _)| *number);
            let broken = numbers.map(|number| (number, broken.clone()));
            (broken.collect(), Counts::default())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_limit_is_that_of_the_tests_asked_for() {
        let first = First {
            whole: 10_000,
            micros: BTreeMap::from([(0, 1_000), (1, 8_000), (2, 500)]),
            ..First::default()
        };
        assert_eq!(first.usual(&[0, 1, 2]), 10_000);
        assert_eq!(first.usual(&[0]), 1_500);
        // Tests timed apart can add up to more than their file.
        let first = First { whole: 1, ..first };
        assert_eq!(first.usual(&[0]), 0);
    }
}
