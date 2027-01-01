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
use crate::dart_runners::{Ended, Jobs, Outcome, Row, Runners, Size};
use crate::dart_strong::{PlanMutant, PlanTest, Program, Results, verdict};
use crate::fault_fs as fs;
use crate::source_manifest::names_word;
use crate::strong_plan::Verdict;

/// What is to be judged, and by what.
pub(crate) struct Trial<'a> {
    pub program: &'a Program<'a>,
    pub tests: &'a [PlanTest],
    /// Each with its number in the program.
    pub mutants: &'a [(usize, &'a PlanMutant)],
    /// The numbers of those that the tests of other packages judge too: that
    /// these let one live is not the end of it.
    pub shared: &'a BTreeSet<usize>,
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
    /// The failure needed a process with the mutant on in child programs too.
    children: bool,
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

type Selected = (usize, Vec<i64>);

/// Starts processes of a program, with a mutant that is also on in what the
/// code under test starts. The file is the one they say of isolates in, if not
/// the pass's own.
type Start<'a> =
    dyn Fn((&Path, usize), Size, Option<&Path>) -> Result<Box<dyn Jobs>, String> + Sync + 'a;

struct Judge<'a> {
    trial: &'a Trial<'a>,
    files: Vec<TestFile>,
    start: &'a Start<'a>,
    runners: Box<dyn Jobs>,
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
    let words = ["WeakReference", "Finalizer", "NativeFinalizer", "forceGC"];
    if words.iter().any(|word| names_word(source, word)) {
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
    fn new(trial: &'a Trial<'a>, start: &'a Start<'a>) -> Result<Self, String> {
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
            start,
            runners: start((&program.main, 0), size, None)?,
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

    fn run(&self, runners: &dyn Jobs, data: Value) -> Result<Outcome, Ended> {
        self.count(|counts| counts.jobs += 1);
        runners.run(data)
    }

    /// The first run of a file, once it is there.
    fn first(&self, file: usize) -> Result<&First, Ended> {
        self.files[file].first.wait().as_ref().map_err(Clone::clone)
    }

    /// The first run of a file whose tests a mutant has run.
    fn known(&self, file: usize) -> &First {
        self.first(file).expect("it was read before")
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
        let mut outcome = self.run(&*self.runners, data.clone())?;
        // All files start at once, which can make a test fail that measures
        // time. The better of two runs counts, and what such a test catches is
        // in doubt.
        if !complete(&outcome) || !outcome.passed() {
            let second = self.run(&*self.runners, data)?;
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
        let rows = outcome.ran.iter();
        rows.for_each(|(number, name, passed, micros, waits, collected)| {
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
        });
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
        let first = self.known(file);
        let numbers = match numbers {
            // All of them have just passed together.
            None if first.all => return Ok(true),
            None => &first.numbers,
            Some(numbers) => numbers,
        };
        once(&self.valid, (file, numbers.clone()), || {
            let outcome = self.run(&*self.runners, self.job(file, first, 0, numbers));
            outcome.map(|outcome| outcome.passed())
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
    fn alone(&self, case: &Case) -> Result<Box<dyn Jobs>, Ended> {
        let program = self.trial.program;
        let (dill, mutant) = match self.own(case) {
            Some(own) => (own, 0),
            None => (program.main.as_path(), case.number),
        };
        self.count(|counts| counts.processes += 1);
        (self.start)((dill, mutant), Size::ONE, None).map_err(Ended::Broken)
    }

    /// Runs tests with a mutant, and says whether they catch it.
    fn kills(
        &self,
        runners: &dyn Jobs,
        file: usize,
        numbers: Option<Vec<i64>>,
        case: (usize, &mut Tally),
    ) -> Result<Option<Catch>, Ended> {
        let first = self.known(file);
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
            children: false,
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
        case.caught = caught?.map(|caught| Catch {
            children: true,
            ..caught
        });
        Ok(())
    }

    /// Which tests of a file start isolates or programs that run code with a
    /// switch: each by itself, in a process where nothing else runs.
    fn starting(&self, file: usize) -> Result<&BTreeSet<i64>, Ended> {
        let find = || {
            let first = self.known(file);
            let program = self.trial.program;
            let note = program.work.join(format!("isolates-{file}"));
            let inside = self.apart.enter();
            let runners =
                (self.start)((&program.main, 0), Size::ONE, Some(&note)).map_err(Ended::Broken)?;
            let mut starting = BTreeSet::new();
            let mut before = None;
            for number in &first.numbers {
                let outcome = self.run(&*runners, self.job(file, first, 0, &[*number]))?;
                // A failed probe may never have reached the child program.
                // Keep this test for a run with the mutant on in children.
                if !outcome.passed() || !outcome.ran.iter().any(|row| row.0 == *number) {
                    starting.insert(*number);
                }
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
            let first = self.known(*file);
            let starting = self.starting(*file)?;
            let chosen = self.select(first, tests.as_ref());
            let mut chosen = chosen.unwrap_or_else(|| first.numbers.clone());
            chosen.retain(|number| starting.contains(number));
            let numbers = case.usable(*file, first, Some(chosen), &BTreeSet::new());
            left.extend(
                numbers
                    .filter(|numbers| !numbers.is_empty())
                    .map(|numbers| (*file, numbers)),
            );
        }
        if left.is_empty() {
            return Ok(None);
        }
        let inside = self.apart.enter();
        let runners = self.alone(case)?;
        let mut left = left.into_iter();
        let caught = left.find_map(|(file, numbers)| {
            let caught = self.kills(&*runners, file, Some(numbers), (case.number, tally));
            caught.transpose()
        });
        drop(runners);
        drop(inside);
        caught.transpose()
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
        let caught = self.tries(case, &**runners, tally);
        drop(started);
        drop(inside);
        caught
    }

    fn tries(
        &self,
        case: &mut Case,
        runners: &dyn Jobs,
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
            let numbers = case.usable(file, self.known(file), None, &nothing);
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
        mut times: usize,
        passing: bool,
    ) -> Result<Option<Outcome>, Ended> {
        loop {
            // Not all in the same one: a test that expects the garbage
            // collector to have run can fail there from the third time on.
            let inside = self.apart.enter();
            let main = &self.trial.program.main;
            let runners = match case {
                Some(case) => self.alone(case),
                None => (self.start)((main, 0), Size::ONE, None).map_err(Ended::Broken),
            }?;
            let outcome = self.run(&*runners, data.clone())?;
            drop(runners);
            drop(inside);
            if outcome.passed() != passing {
                return Ok(None);
            }
            // An endless loop is not a matter of luck.
            let sure = !passing && outcome.outcome != "failed";
            times -= 1;
            if sure || times == 0 {
                return Ok(Some(outcome));
            }
        }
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
        let first = self.known(file);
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
        let mut tries = tries.into_iter();
        loop {
            let Some(numbers) = tries.next() else {
                return Ok(None);
            };
            let asked = numbers.as_ref().unwrap_or(&first.numbers);
            let data = self.job(file, first, case.number, asked);
            let outcome = if strict {
                self.count(|counts| counts.in_new_processes += 1);
                self.always(Some(case), &data, TIMES, false)?
            } else if caught.children || self.own(case).is_some() {
                self.always(Some(case), &data, 1, false)?
            } else {
                Some(self.run(&*self.runners, data)?).filter(|outcome| !outcome.passed())
            };
            let Some(outcome) = outcome else {
                continue;
            };
            case.tests += outcome.ran.len() as u64;
            let fine = if strict && outcome.outcome == "failed" {
                once(&self.steady, (file, asked.clone()), || {
                    let data = self.job(file, first, 0, asked);
                    let steady = self.always(None, &data, TIMES, true);
                    steady.map(|steady| steady.is_some())
                })?
            } else {
                self.passes(file, numbers.as_ref())?
            };
            if fine {
                return Ok(Some(outcome));
            }
        }
    }

    fn failing_test(outcome: &Outcome) -> Option<i64> {
        let ran = outcome.ran.iter().rev().find(|row| !row.2 && row.0 >= 0);
        ran.map(|row| row.0)
    }

    /// Notes that a catch held, with how it came out now.
    fn confirm(&self, case: &mut Case, mut caught: Catch, outcome: Outcome) {
        self.count(|counts| counts.confirmed += 1);
        if outcome.outcome == "failed" {
            caught.own = Self::failing_test(&outcome).or(caught.own);
        } else {
            // A timeout in the file does not confirm the failure of one
            // of its tests. That test may have just passed on its own.
            caught.own = None;
        }
        caught.outcome = outcome;
        case.caught = Some(caught);
    }

    /// Tries a catch again, and the mutant's other tests where it does not
    /// hold.
    fn again(&self, case: &mut Case, mut caught: Catch, strict: bool) -> Result<(), Ended> {
        if let Some(outcome) = self.repeated(case, &caught, strict, (true, true))? {
            // Lateness needs a new process. A failure seen for the first
            // time on a retry needs its own confirmation too.
            caught.confirmed = strict
                || match outcome.outcome.as_str() {
                    "late" => false,
                    "failed" => {
                        caught.outcome.outcome == "failed"
                            && Self::failing_test(&outcome)
                                .is_none_or(|test| caught.own == Some(test))
                    }
                    _ => true,
                };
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
                self.again(case, caught, true)?;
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
                self.again(case, caught, false)?;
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
        let planned = &self.known(caught.file).planned;
        let test = caught.own.and_then(|own| planned.get(&own));
        let said = match outcome.outcome.as_str() {
            "failed" | "crash" => outcome.message.clone().unwrap_or_default(),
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
        let record = |case: &Case| {
            // Tests of another package may catch it yet.
            if case.caught.is_some() || !self.trial.shared.contains(&case.number) {
                let results = self.trial.results;
                results.record(&case.mutant.id, &self.verdict(case));
            }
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
                    record(case);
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
            let caught = case.caught.clone().expect("it is in doubt");
            self.again(case, caught, false)
        });
        let unsettled = |case: &Case| {
            let confirmed = case.caught.as_ref().is_none_or(|caught| caught.confirmed);
            !confirmed && doubtful(case) || self.shaky(case)
        };
        all(&unsettled, &|case| {
            let caught = case.caught.as_mut();
            caught.expect("it is not settled").confirmed = false;
            self.settle(case)?;
            record(case);
            Ok(())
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
        let test = self.known(file).planned.get(&number);
        let name = test.map_or("?", |test| &self.trial.tests[*test].name);
        format!("{}: {name}", self.files[file].path)
    }

    /// Runs the tests that caught something without a change: one can begin to
    /// fail once a process has been used for a while. Slow tests only when they
    /// are in doubt anyway.
    fn control(&self, cases: &[Mutex<Case>], many: usize) {
        let killers = cases.iter().filter_map(|case| {
            let case = case.lock().expect("a case");
            let caught = case.caught.as_ref()?;
            let own = caught.own.filter(|_| !self.shaky(&case))?;
            let usual = self.known(caught.file).micros.get(&own);
            let asked = caught.doubtful || usual.is_none_or(|usual| *usual < QUICK);
            asked.then_some((caught.file, own))
        });
        let mut files = BTreeMap::<usize, BTreeSet<i64>>::new();
        killers.for_each(|(file, own)| {
            files.entry(file).or_default().insert(own);
        });
        each(many, files.into_iter().collect(), |(file, numbers)| {
            let numbers = numbers.into_iter().collect::<Vec<_>>();
            let data = self.job(file, self.known(file), 0, &numbers);
            // Without an answer there is nothing to hold against a test.
            let rows = self.run(&*self.runners, data);
            let rows = rows.map_or_else(|_| Vec::new(), |outcome| outcome.ran);
            let failed = |row: &&Row| !row.2 && numbers.contains(&row.0);
            let failed = rows.iter().filter(failed).map(|row| (file, row.0));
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
        environment.iter().for_each(|(name, value)| {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        });
        Ok(command)
    };
    Runners::start(size, Box::new(start), stop, &program.log())
}

/// Judges the mutants of a program: a verdict for each, by its number, but for
/// those a stop left undecided.
pub(crate) fn judge(trial: &Trial) -> (BTreeMap<usize, Verdict>, Counts) {
    let stop = &trial.results.stop;
    judge_with(trial, &|program, size, note| {
        let runners = start(trial.program, program, size, stop, note)?;
        Ok(Box::new(runners))
    })
}

fn judge_with(trial: &Trial, start: &Start) -> (BTreeMap<usize, Verdict>, Counts) {
    if trial.mutants.is_empty() {
        return Default::default();
    }
    match Judge::new(trial, start) {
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
    use crate::dart_strong::PlanCandidate;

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

    /// What a job asks for: tests, with a mutant or 0 for none.
    struct Ask<'a> {
        mutant: usize,
        tests: &'a [i64],
        /// Whether it is a file's first run, which names its tests.
        first: bool,
        /// Whether it runs in a process of its own.
        alone: bool,
        /// How often the same was asked before.
        time: usize,
        note: Option<&'a Path>,
    }

    impl Ask<'_> {
        /// Whether it is for `mutant` and just these tests.
        fn is(&self, mutant: usize, tests: &[i64]) -> bool {
            !self.first && self.mutant == mutant && self.tests == tests
        }
    }

    type Script = Box<dyn Fn(&Ask) -> Option<Result<Outcome, Ended>> + Send + Sync>;

    /// A package of tests, and what its processes answer.
    struct World {
        /// Each file with its source and its tests.
        files: Vec<(&'static str, &'static str, Vec<&'static str>)>,
        /// Other files of the project.
        others: Vec<(&'static str, &'static str)>,
        /// Each with the tests that reach it, counted over all files, and the
        /// files it has whole.
        mutants: Vec<(usize, Vec<usize>, Vec<&'static str>)>,
        command: Vec<&'static str>,
        /// The mutants with a program of their own, and those that other
        /// packages judge too.
        own: Vec<usize>,
        shared: Vec<usize>,
        /// Whether code with a switch ran in an isolate.
        isolates: bool,
        /// What comes of starting processes: the shared ones first.
        starts: fn(usize) -> Result<(), String>,
        /// What is answered, or else that everything passed.
        script: Script,
        /// Whether the pass has been told to stop.
        stopped: bool,
    }

    fn world(
        script: impl Fn(&Ask) -> Option<Result<Outcome, Ended>> + Send + Sync + 'static,
    ) -> World {
        World {
            files: vec![("test/a_test.dart", "", vec!["x", "y", "z"])],
            others: Vec::new(),
            mutants: vec![(1, vec![0], Vec::new())],
            command: vec!["dart", "test"],
            own: Vec::new(),
            shared: Vec::new(),
            isolates: false,
            starts: |_| Ok(()),
            script: Box::new(script),
            stopped: false,
        }
    }

    struct Judged {
        /// The mutants' verdicts: `1 killed by a/x: why`.
        verdicts: Vec<String>,
        /// What was recorded before all was known.
        early: Vec<String>,
        /// What was asked for, each as `file/mutant/tests`, with a `!` in a
        /// process of its own.
        asked: Vec<String>,
        jobs: Vec<Value>,
        counts: Counts,
    }

    struct Fake {
        world: Arc<World>,
        asked: Arc<Mutex<Vec<(String, Value)>>>,
        alone: bool,
        note: Option<std::path::PathBuf>,
    }

    impl Jobs for Fake {
        fn run(&self, data: Value) -> Result<Outcome, Ended> {
            let number = |name: &str| data[name].as_u64().unwrap() as usize;
            let (file, mutant) = (number("file"), number("mutant"));
            let first = data.get("names").is_some();
            let names = &self.world.files[file].2;
            let tests = match data.get("tests") {
                Some(tests) => serde_json::from_value(tests.clone()).unwrap(),
                None => (0..names.len() as i64).collect::<Vec<_>>(),
            };
            let listed = tests.iter().map(i64::to_string).collect::<Vec<_>>();
            let listed = if first {
                "first".into()
            } else {
                listed.join(" ")
            };
            let mark = if self.alone { "!" } else { "" };
            let said = format!("{file}/{mutant}/{listed}{mark}");
            let time = {
                let mut asked = self.asked.lock().unwrap();
                let time = asked.iter().filter(|(before, _)| *before == said).count();
                asked.push((said, data));
                time
            };
            let ask = Ask {
                mutant,
                tests: &tests,
                first,
                alone: self.alone,
                time,
                note: self.note.as_deref(),
            };
            let answer = (self.world.script)(&ask);
            let mut outcome = answer.unwrap_or_else(|| Ok(passed(&tests)))?;
            let unnamed = outcome.ran.iter_mut().filter(|row| row.1.is_empty());
            for row in unnamed.filter(|row| row.0 >= 0) {
                row.1 = names.get(row.0 as usize).copied().unwrap_or("?").into();
            }
            Ok(outcome)
        }

        fn calm(&self) {}

        fn started(&self) -> usize {
            1
        }
    }

    fn row(number: i64, passed: bool) -> Row {
        (number, String::new(), passed, 1_000, false, false)
    }

    /// One whose name is made anew each time.
    fn named(number: i64, name: String, passed: bool) -> Row {
        (number, name, passed, 1_000, false, false)
    }

    /// One that waits for real time, or does not.
    fn waiting(number: i64, waits: bool, passed: bool) -> Row {
        (number, String::new(), passed, 1_000, waits, false)
    }

    /// One that sees what the garbage collector did.
    fn weak(number: i64, passed: bool) -> Row {
        (number, String::new(), passed, 1_000, false, true)
    }

    /// One that failed much later than it passes.
    fn slow(number: i64) -> Row {
        (number, String::new(), false, 900_000, false, false)
    }

    fn outcome(said: &str, ran: Vec<Row>) -> Outcome {
        Outcome {
            outcome: said.into(),
            micros: 1_000 * ran.len() as u64,
            ran,
            ..Outcome::default()
        }
    }

    fn passed(tests: &[i64]) -> Outcome {
        outcome(
            "passed",
            tests.iter().map(|test| row(*test, true)).collect(),
        )
    }

    /// The test `number` failed.
    fn failed(number: i64) -> Outcome {
        failed_as(row(number, false))
    }

    fn failed_as(row: Row) -> Outcome {
        Outcome {
            message: Some("no".into()),
            ..outcome("failed", vec![row])
        }
    }

    /// A first run in which the tests came out as in `rows`.
    fn began(rows: Vec<Row>) -> Option<Result<Outcome, Ended>> {
        let all = rows.iter().all(|row| row.2);
        Some(Ok(outcome(if all { "passed" } else { "failed" }, rows)))
    }

    fn judged(world: World) -> Judged {
        let root = crate::test_directory::TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
        let sources = world.files.iter().map(|(file, text, _)| (*file, *text));
        for (file, text) in sources.chain(world.others.iter().copied()) {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let files = world.files.iter().map(|(file, ..)| (*file).to_owned());
        let mut program = Program::of_test(&root, false, files.collect());
        let own = world
            .own
            .iter()
            .map(|number| (*number, root.join("own.dill")));
        program.own.extend(own);
        if world.isolates {
            std::fs::write(program.isolates(), "").unwrap();
        }
        let tests = world.files.iter().flat_map(|(file, _, names)| {
            names.iter().map(|name| PlanTest {
                id: format!("{}/{name}", &file[5..6]),
                file: Some((*file).to_owned()),
                name: (*name).to_owned(),
                runnable: true,
                duration_ms: Some(1),
            })
        });
        let mut tests = tests.collect::<Vec<_>>();
        // One that is not run, and one that no file is known of.
        tests.push(PlanTest {
            id: "skipped".into(),
            file: world.files.first().map(|(file, ..)| (*file).to_owned()),
            name: "x".into(),
            runnable: false,
            duration_ms: None,
        });
        tests.push(PlanTest {
            id: "?".into(),
            file: None,
            name: "x".into(),
            runnable: true,
            duration_ms: None,
        });
        let mutants = world
            .mutants
            .iter()
            .map(|(number, tests, whole)| PlanMutant {
                id: format!("m{number}"),
                file: "lib/a.dart".into(),
                index: 0,
                decided: None,
                candidates: tests
                    .iter()
                    .map(|test| PlanCandidate { test: *test })
                    .collect(),
                whole_files: whole.iter().map(|file| (*file).to_owned()).collect(),
            });
        let mutants = mutants.collect::<Vec<_>>();
        let numbers = world.mutants.iter().map(|(number, ..)| *number);
        let numbered = numbers.zip(&mutants).collect::<Vec<_>>();
        let command = world.command.iter().map(|word| (*word).to_owned());
        let command = command.collect::<Vec<_>>();
        let results = Results::of_test(&root);
        if world.stopped {
            std::fs::write(&results.stop, "").unwrap();
        }
        let trial = Trial {
            program: &program,
            tests: &tests,
            mutants: &numbered,
            shared: &world.shared.iter().copied().collect(),
            command: &command,
            results: &results,
        };
        let world = Arc::new(world);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let started = Mutex::new(0);
        let (verdicts, counts) = judge_with(&trial, &|_, size, note| {
            let mut started = started.lock().unwrap();
            *started += 1;
            (world.starts)(*started)?;
            Ok(Box::new(Fake {
                world: Arc::clone(&world),
                asked: Arc::clone(&asked),
                alone: size.most == 1,
                note: note.map(Path::to_path_buf),
            }))
        });
        let verdicts = verdicts.iter().map(|(number, verdict)| {
            let by = verdict.killed_by.as_ref();
            let by = by.map_or(String::new(), |by| format!(" by {by}"));
            let why = verdict.reason.as_ref();
            let why = why.map_or(String::new(), |why| format!(": {why}"));
            format!("{number} {}{by}{why}", verdict.status)
        });
        let early = std::fs::read_to_string(root.join("results")).unwrap();
        let early = early.lines().map(|line| {
            let line = serde_json::from_str::<Value>(line).unwrap();
            line["id"].as_str().unwrap().to_owned()
        });
        let asked = std::mem::take(&mut *asked.lock().unwrap());
        let (asked, jobs) = asked.into_iter().unzip();
        Judged {
            verdicts: verdicts.collect(),
            early: early.collect(),
            asked,
            jobs,
            counts,
        }
    }

    /// The tests that reach a mutant run first, and then all of their file.
    #[test]
    fn a_mutant_survives_once_every_test_of_its_files_let_it() {
        let said = judged(world(|_| None));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.early, ["m1"]);
        assert_eq!(said.asked, ["0/0/first", "0/1/0", "0/1/0 1 2"]);
        let judged = judged(World {
            mutants: Vec::new(),
            ..world(|_| None)
        });
        assert!(judged.asked.is_empty());
    }

    /// That it survives here is no verdict yet where other packages have tests
    /// of it. That it was caught is.
    #[test]
    fn a_mutant_of_several_packages_survives_only_all_of_them() {
        let of = |catches: bool| {
            judged(World {
                shared: vec![1],
                ..world(move |ask| (catches && ask.is(1, &[0])).then(|| Ok(failed(0))))
            })
        };
        let said = of(false);
        assert_eq!(said.verdicts, ["1 survived"]);
        assert!(said.early.is_empty());
        assert_eq!(of(true).early, ["m1"]);
    }

    /// The first test to fail is the one that killed it, if it passes
    /// without the mutant.
    #[test]
    fn a_mutant_is_killed_by_the_test_that_fails_with_it() {
        let said = judged(world(|ask| ask.is(1, &[0]).then(|| Ok(failed(0)))));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert_eq!(said.early, ["m1"]);
        // Without the mutant, right away and once more at the end.
        assert_eq!(said.asked, ["0/0/first", "0/1/0", "0/0/0", "0/0/0"]);
        assert_eq!(said.counts.confirmed, 0);
    }

    /// The cheapest file first. What names no test of a file here is passed
    /// over, and a file asked for whole has no tests to choose from.
    #[test]
    fn the_files_of_a_mutant_run_the_cheapest_first() {
        let files = vec![
            ("test/a_test.dart", "", vec!["x", "y", "z"]),
            ("test/b_test.dart", "", vec!["x"]),
            ("test/c_test.dart", "", Vec::new()),
        ];
        let said = judged(World {
            files,
            mutants: vec![
                (
                    1,
                    vec![1, 0, 3, 5, 99],
                    vec!["test/b_test.dart", "test/none_test.dart"],
                ),
                (2, Vec::new(), vec!["test/c_test.dart", "test/a_test.dart"]),
            ],
            ..world(|_| None)
        });
        assert_eq!(said.verdicts, ["1 survived", "2 survived"]);
        let of = |mutant: &str| {
            let asked = said.asked.iter().filter(|asked| asked.contains(mutant));
            asked.map(String::as_str).collect::<Vec<_>>()
        };
        // Two of three tests of the first, whose time is not most of it.
        assert_eq!(of("/1/"), ["1/1/0", "0/1/0 1", "0/1/0 1 2"]);
        assert_eq!(of("/2/"), ["2/2/", "0/2/0 1 2"]);
    }

    /// How long a test may be silent is known where nobody changed it.
    #[test]
    fn the_silence_a_test_may_keep_is_dart_s_own_unless_somebody_set_it() {
        let limit = |change: fn(&mut World)| {
            let mut world = world(|_| None);
            change(&mut world);
            judged(world).jobs[0]["limit"].as_u64()
        };
        assert_eq!(limit(|_| {}), Some(30_000));
        assert_eq!(limit(|world| world.command.push("--timeout=1s")), None);
        assert_eq!(limit(|world| world.files[0].1 = "@Timeout(a)"), None);
        for text in ["timeout: 1s\n", "include: other.yaml\n"] {
            let mut world = world(|_| None);
            world.others.push(("dart_test.yaml", text));
            assert!(judged(world).jobs[0]["limit"].is_null(), "{text}");
        }
        let mut world = world(|_| None);
        world.others.push(("dart_test.yaml", "tags:\n"));
        assert_eq!(judged(world).jobs[0]["limit"], 30_000);
    }

    /// All files start at once, so a first run in which something failed is
    /// done again. The better one counts, and what a test catches that failed
    /// in the other is in doubt.
    #[test]
    fn a_file_that_does_not_pass_at_first_is_tried_again() {
        let said = judged(world(|ask| {
            let rows = vec![row(0, false), row(1, true), row(-1, false), row(2, true)];
            (ask.first && ask.time == 0).then(|| began(rows)).flatten()
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.counts.unreliable, ["test/a_test.dart: x"]);
        assert!(said.counts.broken.is_empty());

        let said = judged(world(|ask| {
            ask.first
                .then(|| began(vec![row(0, false), row(1, true), row(2, true)]))
                .flatten()
        }));
        let why =
            "tests that run its code do not pass by themselves here (test/a_test.dart: failed: )";
        assert_eq!(said.verdicts, [format!("1 error: {why}")]);
        assert_eq!(said.counts.broken, ["test/a_test.dart: x"]);

        // All its tests pass, and something around them does not.
        let said = judged(world(|ask| {
            let rows = vec![row(0, true), row(1, true), row(2, true), row(-1, false)];
            (ask.first && ask.time == 0).then(|| began(rows)).flatten()
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.asked[..2], ["0/0/first", "0/0/first"]);
        assert!(said.counts.unreliable.is_empty());

        // The second one can be asked for no more.
        let said = judged(world(|ask| match (ask.first, ask.time) {
            (true, 0) => began(vec![row(0, false)]),
            (true, _) => Some(Err(Ended::Broken("gone".into()))),
            _ => None,
        }));
        assert_eq!(said.verdicts, ["1 error: gone"]);
    }

    /// A mutant whose other files have a test that cannot be used may still
    /// be killed. One that has a file whole needs all of its tests, and a
    /// file that does not pass whole is asked for without a mutant too.
    #[test]
    fn a_file_with_a_test_that_fails_is_used_without_it() {
        let script = |kills: bool| {
            world(move |ask| {
                if ask.first {
                    return began(vec![row(0, false), row(1, true), row(2, true)]);
                }
                (kills && ask.mutant == 1).then(|| Ok(failed(2)))
            })
        };
        let whole = |world| World {
            mutants: vec![(1, Vec::new(), vec!["test/a_test.dart"])],
            ..world
        };
        let said = judged(whole(script(false)));
        assert!(said.verdicts[0].starts_with("1 error: tests that run"));
        assert!(said.early.contains(&"m1".to_owned()));
        let said = judged(whole(script(true)));
        assert_eq!(said.verdicts, ["1 killed by a/z: no"]);
        assert!(
            said.asked.contains(&"0/0/1 2".to_owned()),
            "{:?}",
            said.asked
        );
        // Of two such files, the first is named.
        let said = judged(World {
            files: vec![
                ("test/a_test.dart", "", vec!["x"]),
                ("test/b_test.dart", "", vec!["x"]),
            ],
            mutants: vec![(1, vec![0, 1], Vec::new())],
            ..world(|ask| ask.first.then(|| Ok(failed(0))))
        });
        assert_eq!(said.verdicts.len(), 1);
        assert_eq!(said.verdicts[0].matches("_test.dart: failed").count(), 1);
    }

    /// A test that also fails without the mutant when it is asked for by itself
    /// does not catch it, but may with all of its file.
    #[test]
    fn a_test_that_fails_without_the_mutant_catches_nothing() {
        let said = judged(world(|ask| {
            (!ask.first && ask.tests == [0]).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.asked, ["0/0/first", "0/1/0", "0/0/0", "0/1/0 1 2"]);
    }

    /// Names that are made anew in each run are matched by their order.
    #[test]
    fn a_test_whose_name_changes_is_known_by_its_place() {
        let said = judged(world(|ask| {
            if ask.first {
                let rows = (0..3).map(|number| named(number, format!("at {number}"), true));
                return began(rows.collect());
            }
            ask.is(1, &[0]).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        // Fewer than there should be say nothing of which they are.
        let said = judged(world(|ask| {
            let two = || vec![named(0, "one".into(), true), row(1, true)];
            ask.first.then(|| began(two())).flatten()
        }));
        assert!(
            said.verdicts[0].starts_with("1 error: tests that run"),
            "{:?}",
            said.verdicts
        );
        // Nor do more than there should be.
        let said = judged(world(|ask| {
            let four = || {
                let rows = (0..4).map(|number| named(number, format!("at {number}"), true));
                rows.collect()
            };
            ask.first.then(|| began(four())).flatten()
        }));
        assert!(
            said.verdicts[0].starts_with("1 error"),
            "{:?}",
            said.verdicts
        );
    }

    /// A test that waits for real time may have failed for how busy the
    /// machine was: it is asked again at the end.
    #[test]
    fn a_catch_that_may_be_the_machine_s_is_tried_again() {
        let waits = |passed| waiting(0, true, passed);
        let first = move || began(vec![waits(true), row(1, true), row(2, true)]);
        let said = judged(world(move |ask| {
            if ask.first {
                return first();
            }
            ask.is(1, &[0]).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert!(said.early.is_empty());
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (1, 0));

        // The second time it passes. So does the rest, and it survives.
        let said = judged(world(move |ask| {
            if ask.first {
                return first();
            }
            (ask.is(1, &[0]) && ask.time == 0).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (0, 1));
        assert_eq!(said.counts.unreliable, ["test/a_test.dart: x"]);

        // The second time it is not the test that fails.
        let said = judged(world(move |ask| match (ask.is(1, &[0]), ask.time) {
            _ if ask.first => first(),
            (true, 0) => Some(Ok(failed(0))),
            (true, _) => began(vec![row(-1, false), row(0, true)]),
            _ => None,
        }));
        assert!(
            said.verdicts[0].starts_with("1 killed by a/x"),
            "{:?}",
            said.verdicts
        );
        assert_eq!(said.counts.confirmed, 1);

        // It also fails in the control: it has to hold in new processes.
        let said = judged(world(move |ask| {
            if ask.first {
                return first();
            }
            let control = ask.is(0, &[0]) && !ask.alone && ask.time == 1;
            (control || ask.is(1, &[0])).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert_eq!(said.counts.in_new_processes, 1);
    }

    /// A timeout and a test failure in either order are both detections,
    /// but a test that failed only once cannot be named as the killer.
    #[test]
    fn a_timeout_does_not_confirm_a_failing_test() {
        for failure in [0, 1] {
            let said = judged(world(move |ask| {
                if ask.first {
                    return began(vec![waiting(0, true, true), row(1, true), row(2, true)]);
                }
                ask.is(1, &[0]).then(|| {
                    Ok(if ask.time == failure {
                        failed(0)
                    } else {
                        outcome("stuck", Vec::new())
                    })
                })
            }));
            assert_eq!(
                said.verdicts,
                ["1 timeout: test/a_test.dart: its tests wait for what no longer happens"]
            );
            assert_eq!(said.counts.confirmed, failure + 1);
        }
    }

    /// On retry the first test passes and a different one fails. A
    /// different failure still needs to hold before it gets the credit.
    #[test]
    fn two_different_failures_do_not_confirm_each_other() {
        for holds in [false, true] {
            let said = judged(World {
                mutants: vec![(1, vec![1, 0], Vec::new())],
                ..world(move |ask| match (ask.mutant, ask.tests, ask.time) {
                    (1, [0, 1], 0) => Some(Ok(failed_as(slow(0)))),
                    (1, [0, 1], 1) => Some(Ok(failed(1))),
                    (1, [1], _) if holds => Some(Ok(failed(1))),
                    _ => None,
                })
            });
            let expected = if holds {
                "1 killed by a/y: no"
            } else {
                "1 survived"
            };
            assert_eq!(said.verdicts, [expected]);
            assert!(said.asked.contains(&"0/1/1".to_owned()));
        }
    }

    /// Silence that does not come again is no catch, whoever kept it.
    #[test]
    fn a_silence_that_does_not_come_again_is_taken_back() {
        let said = judged(world(|ask| {
            let stuck = || outcome("stuck", vec![row(0, false)]);
            (ask.is(1, &[0]) && ask.time == 0).then(|| Ok(stuck()))
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (0, 1));
        assert!(said.counts.unreliable.is_empty());
    }

    /// So is one that took much longer than it does without a mutant.
    #[test]
    fn a_catch_that_took_long_is_tried_again() {
        let said = judged(world(|ask| {
            let slow = || failed_as(slow(0));
            (ask.is(1, &[0]) && ask.time == 0).then(|| Ok(slow()))
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.counts.taken_back, 1);
    }

    /// What ends without a test that failed: an endless loop is sure, silence
    /// and lateness are tried again, and lateness in a new process too.
    #[test]
    fn how_a_mutant_that_never_ends_ended_is_said() {
        for (ended, says, confirmed, apart) in [
            (
                "loop",
                "1 timeout: test/a_test.dart: it goes on without an end",
                0,
                false,
            ),
            (
                "stuck",
                "1 timeout: test/a_test.dart: its tests wait for what no longer happens",
                1,
                false,
            ),
            (
                "late",
                "1 timeout: test/a_test.dart: its tests took far longer than without it",
                2,
                true,
            ),
            ("crash", "1 killed: test/a_test.dart: ", 1, false),
        ] {
            let said = judged(world(move |ask| {
                ask.is(1, &[0]).then(|| Ok(outcome(ended, Vec::new())))
            }));
            assert_eq!(said.verdicts, [says], "{ended}");
            assert_eq!(said.counts.confirmed, confirmed, "{ended}");
            let new = said.asked.contains(&"0/1/0!".to_owned());
            assert_eq!(new, apart, "{ended}: {:?}", said.asked);
        }
    }

    /// A file that fails without one of its tests failing, as one that does
    /// not load: in doubt only where a test of it waits for real time.
    #[test]
    fn a_file_that_fails_as_a_whole_catches_a_mutant() {
        for waits in [false, true] {
            let said = judged(world(move |ask| {
                if ask.first {
                    let one = waiting(0, waits, true);
                    return began(vec![one, row(1, true), row(2, true)]);
                }
                ask.is(1, &[0]).then(|| Ok(outcome("failed", Vec::new())))
            }));
            assert_eq!(said.verdicts, ["1 killed: test/a_test.dart: "]);
            assert_eq!(said.counts.confirmed, usize::from(waits));
        }
        // What fails as the file is loaded is no test of its own.
        let said = judged(world(|ask| ask.is(1, &[0]).then(|| Ok(failed(-1)))));
        assert_eq!(said.verdicts, ["1 killed: test/a_test.dart: no"]);
    }

    /// A test that failed without a mutant once has to catch it five times in
    /// new processes, and to pass five times without it.
    #[test]
    fn what_a_test_catches_that_fails_for_no_reason_has_to_hold() {
        // It fails in the control at the end.
        let control = |ask: &Ask| ask.is(0, &[0]) && !ask.alone && ask.time == 1;
        let said = judged(world(move |ask| {
            (ask.is(1, &[0]) || control(ask)).then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        let apart = |said: &Judged, what: &str| {
            let asked = said.asked.iter().filter(|asked| *asked == what);
            asked.count()
        };
        assert_eq!((apart(&said, "0/1/0!"), apart(&said, "0/0/0!")), (5, 5));
        assert_eq!(said.counts.confirmed, 1);

        // What fails in the control may be something around the test.
        let said = judged(world(move |ask| match (ask.is(1, &[0]), control(ask)) {
            (true, _) => Some(Ok(failed(0))),
            (_, true) => Some(Ok(failed(-1))),
            _ => None,
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert_eq!(said.counts.in_new_processes, 0);

        // It fails without the mutant too: nothing else catches it.
        let said = judged(world(move |ask| {
            let fails = ask.is(1, &[0]) || control(ask) || ask.is(0, &[0]) && ask.alone;
            fails.then(|| Ok(failed(0)))
        }));
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.counts.taken_back, 1);

        // Alone it does not hold, and after the tests before it, it does.
        let said = judged(World {
            mutants: vec![(1, vec![1, 0], Vec::new())],
            ..world(|ask| {
                let control = ask.is(0, &[1]) && !ask.alone && ask.time == 0;
                (ask.is(1, &[0, 1]) || control).then(|| Ok(failed(1)))
            })
        });
        assert_eq!(said.verdicts, ["1 killed by a/y: no"]);
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (1, 0));
        // The last word on it is the last that is written.
        assert_eq!(said.early, ["m1", "m1"]);
    }

    /// Where the first catch does not hold, another test may catch it.
    #[test]
    fn another_test_may_catch_what_the_first_one_did_not() {
        let said = judged(world(|ask| {
            let slow = |number| failed_as(slow(number));
            match (ask.mutant, ask.tests, ask.time) {
                (1, [0], 0) => Some(Ok(slow(0))),
                // In doubt once more, and then not.
                (1, [0, 1, 2], 0) => Some(Ok(slow(1))),
                (1, [0, 1, 2], 2) => Some(Ok(failed(2))),
                _ => None,
            }
        }));
        assert_eq!(said.verdicts, ["1 killed by a/z: no"]);
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (0, 2));
    }

    /// A test that sees what the garbage collector did depends on what ran
    /// before it. The others decide without it.
    #[test]
    fn a_test_that_sees_the_garbage_collector_is_asked_last() {
        let of = move |catches: Option<i64>| World {
            mutants: vec![(1, vec![0, 1, 2], Vec::new())],
            ..world(move |ask| {
                if ask.first {
                    return began(vec![weak(0, true), row(1, true), row(2, true)]);
                }
                let catches = catches.filter(|test| ask.mutant == 1 && ask.tests.contains(test));
                catches.map(|test| Ok(failed(test)))
            })
        };
        let said = judged(of(None));
        assert_eq!(said.verdicts, ["1 survived"]);
        let said = judged(of(Some(2)));
        assert_eq!(said.verdicts, ["1 killed by a/z: no"]);
        assert_eq!(said.early, ["m1"]);
        // It has to hold in new processes.
        let said = judged(of(Some(0)));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert_eq!(said.early, ["m1"]);
        assert!(said.counts.in_new_processes > 0);
        // It does not, and nothing else catches it.
        let mut not = of(None);
        not.script = Box::new(|ask| {
            if ask.first {
                return began(vec![weak(0, true), row(1, true), row(2, true)]);
            }
            let fails = ask.mutant == 1 && ask.tests.contains(&0) && !ask.alone;
            fails.then(|| Ok(failed_as(weak(0, false))))
        });
        let said = judged(not);
        assert_eq!(said.verdicts, ["1 survived"]);
        assert_eq!(said.counts.taken_back, 1);
        // The process ends as all of them run.
        let mut gone = of(None);
        gone.script = Box::new(|ask| {
            if ask.first {
                return began(vec![weak(0, true), row(1, true), row(2, true)]);
            }
            (ask.mutant == 1).then(|| Err(Ended::Broken("gone".into())))
        });
        assert_eq!(judged(gone).verdicts, ["1 error: gone"]);
        // All it has are such tests.
        let mut only = of(None);
        only.files[0].2 = vec!["x"];
        only.mutants = vec![(1, vec![0], Vec::new())];
        only.script = Box::new(move |ask| match ask.mutant {
            0 if ask.first => began(vec![weak(0, true)]),
            1 if ask.time == 0 => Some(Ok(failed_as(weak(0, false)))),
            _ => None,
        });
        assert_eq!(judged(only).verdicts, ["1 survived"]);
    }

    /// What a test's file and what it names by path say of the collector
    /// counts for all of its tests.
    #[test]
    fn a_file_that_mentions_the_garbage_collector_has_only_such_tests() {
        let collects = |others: &[(&'static str, &'static str)], source: &'static str| {
            let mut world = world(|ask| (ask.mutant == 1).then(|| Ok(failed(0))));
            world.files[0].1 = source;
            world.others = others.to_vec();
            judged(world).counts.in_new_processes > 0
        };
        assert!(collects(&[], "WeakReference(a);"));
        assert!(!collects(&[], "a(useWeakReference: true);"));
        let imports = "import 'b.dart';\nimport broken;\nimport 'c\nimport 'package:a/a.dart';\nexport \"c.txt\";\nvoid f() {}\n";
        assert!(!collects(
            &[("test/b.dart", "part 'a_test.dart';\n")],
            imports
        ));
        assert!(collects(
            &[("test/b.dart", "final Finalizer a;\n")],
            imports
        ));
    }

    /// A mutant that compiles only by itself runs in processes of its own,
    /// also where it is tried again.
    #[test]
    fn a_mutant_with_a_program_of_its_own_runs_in_it() {
        let slow = |passes: bool| World {
            own: vec![1],
            isolates: true,
            ..world(move |ask| {
                let slow = || failed_as(slow(0));
                (ask.is(1, &[0]) && (ask.time == 0 || !passes)).then(|| Ok(slow()))
            })
        };
        let said = judged(slow(false));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        let of = said.asked.iter().filter(|asked| asked.contains("/1/"));
        assert_eq!(of.collect::<Vec<_>>(), ["0/1/0!", "0/1/0!"]);
        assert_eq!(judged(slow(true)).verdicts, ["1 survived"]);
        let said = judged(World {
            starts: |time| {
                if time == 1 {
                    Ok(())
                } else {
                    Err("no room".into())
                }
            },
            ..slow(false)
        });
        assert_eq!(said.verdicts, ["1 error: no room"]);
        // It ends as it is tried again.
        let said = judged(World {
            own: vec![1],
            ..world(|ask| {
                let slow = || failed_as(self::slow(0));
                let gone = || Err(Ended::Broken("gone".into()));
                let again = if ask.time == 0 { Ok(slow()) } else { gone() };
                ask.is(1, &[0]).then_some(again)
            })
        });
        assert_eq!(said.verdicts, ["1 error: gone"]);
    }

    #[test]
    fn a_failed_isolate_check_does_not_rule_out_a_child_process() {
        for incomplete in [failed(0), passed(&[]), passed(&[2])] {
            let said = judged(World {
                isolates: true,
                ..world(move |ask| {
                    if ask.note.is_some() && ask.tests == [0] {
                        return Some(Ok(incomplete.clone()));
                    }
                    (ask.alone && ask.is(1, &[0])).then(|| Ok(failed(0)))
                })
            });
            assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        }
    }

    #[test]
    fn a_failure_in_a_child_process_keeps_the_mutant_on_for_confirmation() {
        let said = judged(World {
            isolates: true,
            ..world(|ask| {
                if let (Some(note), [0]) = (ask.note, ask.tests) {
                    std::fs::write(note, "").unwrap();
                }
                (ask.alone && ask.is(1, &[0])).then(|| Ok(failed_as(slow(0))))
            })
        });
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
        assert_eq!((said.counts.confirmed, said.counts.taken_back), (1, 0));
        assert!(said.counts.unreliable.is_empty());
    }

    /// Code that ran in an isolate a test started has the mutant on only in a
    /// process of its own: the tests that start one run there again.
    #[test]
    fn a_test_that_starts_an_isolate_runs_again_with_the_mutant_on_in_it() {
        let isolates = |script: fn(&Ask) -> Option<Result<Outcome, Ended>>| World {
            isolates: true,
            mutants: vec![(1, vec![1], Vec::new())],
            ..world(move |ask| {
                if let (Some(note), [1]) = (ask.note, ask.tests) {
                    std::fs::write(note, "").unwrap();
                }
                script(ask)
            })
        };
        let said = judged(isolates(|ask| {
            (ask.alone && ask.is(1, &[1])).then(|| Ok(failed(1)))
        }));
        assert_eq!(said.verdicts, ["1 killed by a/y: no"]);
        assert_eq!(judged(isolates(|_| None)).verdicts, ["1 survived"]);
        // It is not reached by a test that starts one.
        let said = judged(World {
            mutants: vec![(1, vec![2], Vec::new())],
            ..isolates(|_| None)
        });
        assert_eq!(said.verdicts, ["1 survived"]);
        assert!(
            !said.asked.contains(&"0/1/2!".to_owned()),
            "{:?}",
            said.asked
        );

        // It is reached by no test, or is in a file without any.
        let said = judged(World {
            files: vec![
                ("test/a_test.dart", "", vec!["x", "y", "z"]),
                ("test/b_test.dart", "", Vec::new()),
            ],
            mutants: vec![
                (1, vec![99], Vec::new()),
                (2, Vec::new(), vec!["test/b_test.dart"]),
            ],
            ..isolates(|_| None)
        });
        assert_eq!(said.verdicts, ["1 survived", "2 survived"]);

        // Each step of it that fails.
        let said = judged(isolates(|ask| {
            (ask.alone && ask.mutant == 1).then(|| Err(Ended::Broken("gone".into())))
        }));
        assert_eq!(said.verdicts, ["1 error: gone"]);
        let said = judged(isolates(|ask| {
            ask.note.map(|_| Err(Ended::Broken("gone".into())))
        }));
        assert_eq!(said.verdicts, ["1 error: gone"]);
        for (starts, why) in [
            (
                (|time| {
                    if time == 2 {
                        Err("no room".into())
                    } else {
                        Ok(())
                    }
                }) as fn(usize) -> _,
                "no room",
            ),
            (
                |time| {
                    if time == 3 {
                        Err("no more".into())
                    } else {
                        Ok(())
                    }
                },
                "no more",
            ),
        ] {
            let said = judged(World {
                starts,
                ..isolates(|_| None)
            });
            assert_eq!(said.verdicts, [format!("1 error: {why}")]);
        }
        // What says so cannot be taken away again.
        let said = judged(World {
            isolates: true,
            ..world(|ask| {
                if let Some(note) = ask.note {
                    std::fs::create_dir_all(note).unwrap();
                }
                None
            })
        });
        assert!(
            said.verdicts[0].starts_with("1 error: "),
            "{:?}",
            said.verdicts
        );
    }

    /// Processes that end for good say why, wherever the pass was.
    #[test]
    fn a_program_that_no_longer_runs_leaves_an_error() {
        let said = judged(World {
            starts: |_| Err("no room".into()),
            ..world(|_| None)
        });
        assert_eq!(said.verdicts, ["1 error: no room"]);
        assert!(said.asked.is_empty());

        let gone: fn() -> Option<Result<Outcome, Ended>> =
            || Some(Err(Ended::Broken("gone".into())));
        let slow = || Some(Ok(failed_as(self::slow(0))));
        let scripts: [(&str, Script); 8] = [
            (
                "a first run",
                Box::new(move |ask| ask.first.then(gone).flatten()),
            ),
            (
                "the tests that reach it",
                Box::new(move |ask| ask.is(1, &[0]).then(gone).flatten()),
            ),
            (
                "all of the file",
                Box::new(move |ask| ask.is(1, &[0, 1, 2]).then(gone).flatten()),
            ),
            (
                "the same without it",
                Box::new(move |ask| match ask.tests {
                    [0] if ask.mutant == 1 => Some(Ok(failed(0))),
                    [0] => gone(),
                    _ => None,
                }),
            ),
            (
                "a second time",
                Box::new(move |ask| match (ask.is(1, &[0]), ask.time) {
                    (true, 0) => slow(),
                    (true, _) => gone(),
                    _ => None,
                }),
            ),
            (
                "another test after the first did not hold",
                Box::new(move |ask| match (ask.mutant, ask.tests, ask.time) {
                    (1, [0], 0) => slow(),
                    (1, [0, 1, 2], _) => gone(),
                    _ => None,
                }),
            ),
            (
                "a new process with it",
                Box::new(move |ask| match (ask.is(1, &[0]), ask.alone) {
                    (true, true) => gone(),
                    (true, false) => Some(Ok(outcome("late", Vec::new()))),
                    _ => None,
                }),
            ),
            (
                "a new process without it",
                Box::new(move |ask| match (ask.mutant, ask.tests, ask.alone) {
                    (0, [0], true) => gone(),
                    (1, [0], _) => Some(Ok(failed(0))),
                    (0, [0], false) if ask.time == 1 => Some(Ok(failed(0))),
                    _ => None,
                }),
            ),
        ];
        for (place, script) in scripts {
            let said = judged(World {
                script,
                ..world(|_| None)
            });
            assert_eq!(said.verdicts, ["1 error: gone"], "{place}");
        }
        // No process can be started for what is in doubt.
        let said = judged(World {
            starts: |time| {
                if time == 1 {
                    Ok(())
                } else {
                    Err("no room".into())
                }
            },
            ..world(|ask| {
                let late = || outcome("late", Vec::new());
                ask.is(1, &[0]).then(|| Ok(late()))
            })
        });
        assert_eq!(said.verdicts, ["1 error: no room"]);
        // One of two tests catches it, and then:
        let scripts: [(&str, Script); 4] = [
            (
                "that test alone without it",
                Box::new(move |ask| match (ask.mutant, ask.tests) {
                    (1, [0, 1]) => slow(),
                    (1, [0]) => Some(Ok(failed(0))),
                    (0, [0]) => gone(),
                    _ => None,
                }),
            ),
            (
                "the others, as it does not hold",
                Box::new(move |ask| match (ask.mutant, ask.tests) {
                    (1, [0, 1]) if ask.time == 0 => Some(Ok(failed(0))),
                    (0, [0]) if !ask.alone => Some(Ok(failed(0))),
                    (1, [1] | [1, 2]) => gone(),
                    _ => None,
                }),
            ),
            (
                "it and those before it, as nothing else does",
                Box::new(move |ask| match (ask.mutant, ask.tests) {
                    (1, [0, 1]) if ask.alone => gone(),
                    (1, [0, 1]) => Some(Ok(failed(1))),
                    (0, [1]) if !ask.alone => Some(Ok(failed(1))),
                    _ => None,
                }),
            ),
            (
                "another in doubt",
                Box::new(move |ask| match (ask.mutant, ask.tests, ask.time) {
                    (1, [0, 1], 0) => slow(),
                    (1, [0, 1, 2], 0) => Some(Ok(failed_as(self::slow(1)))),
                    (1, [1], _) => gone(),
                    _ => None,
                }),
            ),
        ];
        for (place, script) in scripts {
            let said = judged(World {
                script,
                mutants: vec![(1, vec![0, 1], Vec::new())],
                ..world(|_| None)
            });
            assert_eq!(
                said.verdicts,
                ["1 error: gone"],
                "{place}: {:?}",
                said.asked
            );
        }
        // The control at the end can do without an answer.
        let said = judged(world(move |ask| match (ask.mutant, ask.tests, ask.time) {
            (1, [0], _) => Some(Ok(failed(0))),
            (0, [0], 1) => gone(),
            _ => None,
        }));
        assert_eq!(said.verdicts, ["1 killed by a/x: no"]);
    }

    /// A pass that was told to stop does not know of what was left.
    #[test]
    fn a_pass_that_stops_leaves_no_verdict() {
        let said = judged(World {
            stopped: true,
            mutants: vec![(1, vec![0], Vec::new()), (2, vec![1], Vec::new())],
            ..world(|ask| (ask.mutant == 1).then_some(Err(Ended::Stopped)))
        });
        assert_eq!(said.verdicts, ["2 survived"]);
        assert!(said.early.is_empty());
    }

    /// The Flutter of a package may have no engine that runs tests here.
    #[test]
    fn a_program_that_cannot_be_started_says_why() {
        let root = tempfile::tempdir().unwrap();
        let program = Program::of_test(root.path(), true, Vec::new());
        let results = Results::of_test(root.path());
        let (_, mutant) = (
            0,
            PlanMutant {
                id: "m1".into(),
                file: String::new(),
                index: 0,
                decided: None,
                candidates: Vec::new(),
                whole_files: Vec::new(),
            },
        );
        let (verdicts, _) = judge(&Trial {
            program: &program,
            tests: &[],
            mutants: &[(1, &mutant)],
            shared: &BTreeSet::new(),
            command: &[],
            results: &results,
        });
        assert_eq!(verdicts[&1].status, "error");
        let why = verdicts[&1].reason.as_deref().unwrap();
        assert!(why.ends_with("has no engine for tests"), "{why}");
    }
}
