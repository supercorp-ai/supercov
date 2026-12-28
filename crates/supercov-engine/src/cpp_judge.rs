//! Runs the tests of C and C++ mutants, and says what each run shows.
//!
//! A mutant's tests run in the programs they were measured in, the cheapest
//! first and several in one process. A failure counts only if the same tests
//! pass in the same way without the mutant: tests may lean on others that ran
//! before them, need more memory than a mutant is given, or stand in the way
//! of each other. Then the whole program runs, then with more room, then
//! alone in the copy itself.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use crate::cpp_build::environment;
use crate::cpp_evidence::{Case, Program};
use crate::cpp_limits::{Ended, Limits, Watch};
use crate::cpp_project::State;
use crate::cpp_strong::{Results, Work, verdict};
use crate::cpp_yard::Yard;
use crate::fault_fs as fs;
use crate::strong_driver::StrongPass;
use crate::strong_plan::Verdict;

/// The frameworks, by the numbers they report as.
const GOOGLETEST: usize = 1;
const CATCH2: usize = 2;
const DOCTEST: usize = 3;
const UNITY: usize = 4;
const BOOST: usize = 5;
const CPPUTEST: usize = 6;

/// What the names of Supercov's own settings for a program begin with.
const OWN: &str = "SUPERCOV_CPP_";

/// More names than this are not given to a process.
#[cfg(windows)]
const LONGEST: usize = 20_000;
#[cfg(not(windows))]
const LONGEST: usize = 100_000;

/// What starting a process costs besides the program, in microseconds.
const SPAWN: u64 = 3_000;

/// The least CPU time a run may take: far more than a short test needs, and
/// little to wait for a loop that does not end.
const LEAST: Duration = Duration::from_millis(200);

/// How much CPU time tests that took this long may take.
fn limit(took: Duration, way: usize) -> Duration {
    (took * if way == PRIVATE { 10 } else { 40 }).max(LEAST)
}

/// The same for a command that nobody timed.
const UNKNOWN: Duration = Duration::from_secs(60);

/// What the C library of Linux reads its settings from.
const TUNABLES: &str = "GLIBC_TUNABLES";

/// The one that fills what memory a program is given.
const FILLS: &str = "glibc.malloc.perturb=85";

/// How a program runs, from the fastest to the one that disturbs it least.
const PRIVATE: usize = 0;
const ROOMY: usize = 1;
const ALONE: usize = 2;

/// Programs of a run that are one but for which of its tests they ran.
struct Runnable {
    program: Program,
    /// The arguments with which it runs all of `program.cases`; none where
    /// they are the tests of several processes.
    whole: Option<Vec<String>>,
    /// Whether it takes the names of tests to run.
    selects: bool,
    /// Whether it is no program of the build but what starts one.
    script: bool,
    /// Whether another program is what says how it went.
    command: bool,
    /// Microseconds before its first test and after its last.
    start: u64,
    /// How long that other program takes, once it ran without a mutant.
    spent: OnceLock<Duration>,
    way: AtomicUsize,
    lock: RwLock<()>,
}

/// The name of a test as Catch2 reads it in a list of tests.
fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for letter in name.chars() {
        if matches!(letter, '\\' | ',' | '[' | ']' | '"' | '*' | '~') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

/// Which of a program's arguments say what tests it runs.
fn selection(program: &Program) -> Vec<usize> {
    let arguments = &program.arguments;
    let starts = |names: &[&str]| {
        let named = |argument: &String| names.iter().any(|name| argument.starts_with(name));
        let first = arguments.iter().skip(1).position(named);
        first.map(|at| at + 1).into_iter().collect()
    };
    // An option and what it takes may be one word or two.
    let all = |names: &[&str]| {
        let mut found = Vec::new();
        let mut at = 1;
        while at < arguments.len() && arguments[at] != "--" {
            let named = names.iter().find(|name| arguments[at].starts_with(**name));
            let words = named.map_or(0, |name| 1 + usize::from(arguments[at] == **name));
            found.extend((at..at + words).filter(|at| *at < arguments.len()));
            at += words.max(1);
        }
        found
    };
    match program.framework {
        BOOST => all(&["--run_test", "-t"]),
        CPPUTEST => all(&["-sg", "-g", "-sn", "-n", "-st", "-t"]),
        GOOGLETEST => starts(&["--gtest_filter="]),
        DOCTEST => starts(&["--test-case=", "-tc=", "--dt-test-case=", "-dt-tc="]),
        CATCH2 => {
            let [case] = &program.cases[..] else {
                return Vec::new();
            };
            let plain = |text: &str| text.replace('\\', "");
            let same = |argument: &String| plain(argument) == plain(&case.name);
            let named = arguments.iter().skip(1).position(same);
            named.map(|at| at + 1).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// Whether a program with these arguments, none of which select tests, runs
/// those it is given besides.
fn takes_names(framework: usize, arguments: &[String]) -> bool {
    match framework {
        GOOGLETEST | DOCTEST | UNITY | BOOST | CPPUTEST => true,
        // A word may be what an option before it takes, or tests to run.
        CATCH2 => {
            let words = arguments.windows(2);
            let mut words = words.filter(|pair| !pair[1].starts_with('-'));
            words.all(|pair| pair[0].starts_with('-') && !pair[0].contains('='))
        }
        _ => false,
    }
}

/// The most letters an argument has around the name of a test.
const AROUND: usize = 12;

/// What a process is run with again, without what is Supercov's.
fn own(environment: &[String]) -> Vec<String> {
    let own = |word: &&String| !word.starts_with(OWN);
    environment.iter().filter(own).cloned().collect()
}

fn runnables(programs: &[Program]) -> Vec<Runnable> {
    type Key = (usize, Vec<String>, PathBuf, Vec<String>, Option<String>);
    let mut places = HashMap::<Key, usize>::new();
    let mut out = Vec::<Runnable>::new();
    for program in programs.iter().filter(|program| !program.cases.is_empty()) {
        let mut rest = program.arguments.clone();
        for at in selection(program).into_iter().rev() {
            rest.remove(at);
        }
        let environment = own(&program.environment);
        let judged = program.judged.clone();
        let key = (
            program.framework,
            rest.clone(),
            program.directory.clone(),
            environment.clone(),
            judged.as_ref().map(|(name, _)| name.clone()),
        );
        let of_tests = program.cases.iter().map(|case| case.microseconds);
        let start = (program.milliseconds * 1000).saturating_sub(of_tests.sum());
        if let Some(at) = places.get(&key) {
            let known = &mut out[*at];
            if known.program.arguments != program.arguments {
                known.whole = None;
            }
            known.start = known.start.min(start);
            let cases = &mut known.program.cases;
            let names = cases.iter().map(|case| case.name.clone());
            let names = names.collect::<BTreeSet<_>>();
            let new = program.cases.iter();
            cases.extend(new.filter(|case| !names.contains(&case.name)).cloned());
            continue;
        }
        places.insert(key, out.len());
        let binary = program.arguments.first().map_or("", String::as_str);
        let command = judged.is_some() || program.redirected;
        out.push(Runnable {
            selects: takes_names(program.framework, &rest),
            whole: Some(program.arguments.clone()),
            script: program.framework == 0 && !crate::cpp_build::is_built(Path::new(binary)),
            command,
            start,
            spent: OnceLock::new(),
            way: AtomicUsize::new(if command { ALONE } else { PRIVATE }),
            lock: RwLock::new(()),
            program: Program {
                arguments: rest,
                environment,
                ..program.clone()
            },
        });
    }
    out
}

/// Some of a program's tests, by their places in it, or all of them.
type Chosen = Option<Vec<usize>>;

impl Runnable {
    /// How long these tests took, and the program around them.
    fn took(&self, chosen: &Chosen) -> Duration {
        if let Some(spent) = self.spent.get() {
            return *spent;
        }
        let time = |case: &Case| case.microseconds;
        let tests = match chosen {
            Some(chosen) => chosen.iter().map(|at| time(&self.program.cases[*at])).sum(),
            None => self.program.cases.iter().map(time).sum::<u64>(),
        };
        Duration::from_micros(self.start + tests)
    }

    /// The runs that can show a mutant which these tests reached, each with
    /// what it costs: the quickest tests first, as one of them often fails.
    fn runs(&self, mut reached: Vec<usize>) -> Vec<(u64, Chosen)> {
        let cases = &self.program.cases;
        let whole = |cost| vec![(cost, None)];
        let all = self.took(&None).as_micros() as u64 + SPAWN;
        if !self.selects {
            return whole(all);
        }
        let start = self.start + SPAWN;
        reached.sort_by_key(|at| cases[*at].microseconds);
        let mut runs = Vec::new();
        let (mut cost, mut limit) = (0, start * 2);
        let mut chunk = Vec::new();
        for at in reached {
            let time = cases[at].microseconds;
            if cost + time > limit && !chunk.is_empty() {
                runs.push((start + cost, std::mem::take(&mut chunk)));
                limit = (limit * 4).max(time);
                cost = 0;
            }
            cost += time;
            chunk.push(at);
        }
        runs.push((start + cost, chunk));
        let runs = runs.into_iter().map(|(cost, mut chunk)| {
            chunk.sort_unstable();
            let length = chunk.iter().map(|at| cases[*at].name.len() + AROUND);
            let every = chunk.len() == cases.len() && self.whole.is_some();
            let whole = every || length.sum::<usize>() > LONGEST;
            (cost, (!whole).then_some(chunk))
        });
        runs.collect()
    }

    /// The arguments and the settings with which these tests run.
    fn arguments(&self, chosen: &Chosen) -> (Vec<String>, Option<(&'static str, String)>) {
        if let (None, Some(whole)) = (chosen, &self.whole) {
            return (whole.clone(), None);
        }
        let mut arguments = self.program.arguments.clone();
        let cases = &self.program.cases;
        let names = match chosen {
            Some(chosen) => chosen.iter().map(|at| cases[*at].name.as_str()).collect(),
            None => cases
                .iter()
                .map(|case| case.name.as_str())
                .collect::<Vec<_>>(),
        };
        // Without names it runs every test it has.
        if names.iter().map(|name| name.len() + AROUND).sum::<usize>() > LONGEST {
            return (arguments, None);
        }
        match self.program.framework {
            GOOGLETEST => (arguments, Some(("GTEST_FILTER", names.join(":")))),
            CATCH2 => {
                let names = names.into_iter().map(escaped);
                arguments.push(names.collect::<Vec<_>>().join(","));
                (arguments, None)
            }
            DOCTEST => {
                // Not every version can have a comma in a name; all take `?`
                // for any letter.
                let names = names.into_iter().map(|name| name.replace(['\\', ','], "?"));
                let names = names.collect::<Vec<_>>().join(",");
                arguments.push(format!("--test-case={names}"));
                (arguments, None)
            }
            UNITY => (arguments, Some(("SUPERCOV_CPP_TESTS", names.join("\n")))),
            // In front: what is after `--` is the tests' own.
            BOOST => {
                let names = names.into_iter().map(|name| format!("--run_test={name}"));
                arguments.splice(1..1, names);
                (arguments, None)
            }
            CPPUTEST => {
                let names = names.into_iter().filter_map(|name| name.split_once('.'));
                let names = names.flat_map(|(group, name)| ["-sg", group, "-sn", name]);
                arguments.splice(1..1, names.map(str::to_owned));
                (arguments, None)
            }
            _ => (arguments, None),
        }
    }
}

/// What a run showed.
struct Ran {
    ended: Ended,
    /// How many tests a framework began, and the name of the last.
    began: usize,
    last: String,
    time: Duration,
}

impl Ran {
    /// Whether every one of `chosen` ran, where that is known.
    fn complete(&self, chosen: &Chosen) -> bool {
        self.ended != Ended::Passed || self.began >= chosen.as_ref().map_or(0, Vec::len)
    }
}

/// What tests do without a mutant.
#[derive(Clone)]
struct Control {
    /// Why they do not pass, or nothing where they do.
    why: Option<String>,
    /// Whether they took longer than a mutant is given at first.
    slow: bool,
    time: Duration,
}

/// How many times what a run is given at first: a mutant that ran out of it,
/// and what is known to end, whenever it does.
const LONGER: u32 = 3;
const LONGEST_YET: u32 = 15;

/// The mutant of a run: its number, and what it is to a program under test.
type On<'a> = Option<(u32, &'a str)>;

struct Judge<'a> {
    programs: Vec<Runnable>,
    watch: Watch,
    /// Where the workers' own directories are.
    yards: PathBuf,
    workers: AtomicUsize,
    /// When the measured tests began.
    first: SystemTime,
    workspace: &'a Path,
    /// The user's command, and what it runs with.
    command: &'a [String],
    environment: Vec<(OsString, OsString)>,
    /// One at a time runs what is not one of the programs.
    commands: Mutex<()>,
    /// What these tests do without a mutant.
    controls: Mutex<HashMap<(usize, Chosen, usize), Control>>,
    results: &'a Results,
    runs: AtomicUsize,
}

thread_local! {
    static YARD: RefCell<Option<Yard>> = const { RefCell::new(None) };
}

impl Judge<'_> {
    /// Runs these tests in this way, the shortest once more if they take too
    /// long: that may be from filling the memory a mutant asks for, or from a
    /// machine that is busy with something else.
    fn execute(&self, at: usize, chosen: &Chosen, way: usize, on: On) -> Ran {
        let runnable = &self.programs[at];
        if runnable.command {
            let alone = || self.control(at, &None, ALONE).time;
            runnable.spent.get_or_init(alone);
        }
        let took = runnable.took(chosen);
        let ran = self.once(at, chosen, way, on, 1);
        if ran.ended == Ended::TimedOut && limit(took, way) == LEAST && !self.results.stopped() {
            return self.once(at, chosen, way, on, LONGER);
        }
        ran
    }

    /// Runs these tests in this way, with so many times what they may take.
    fn once(&self, at: usize, chosen: &Chosen, way: usize, on: On, times: u32) -> Ran {
        let runnable = &self.programs[at];
        self.runs.fetch_add(1, Ordering::Relaxed);
        let (_shared, _alone) = if way == ALONE {
            (None, Some(runnable.lock.write()))
        } else {
            (Some(runnable.lock.read()), None)
        };
        let _command = runnable.command.then(|| self.commands.lock());
        YARD.with_borrow_mut(|yard| {
            let yard = yard.get_or_insert_with(|| {
                let worker = self.workers.fetch_add(1, Ordering::Relaxed);
                Yard::new(self.yards.join(worker.to_string()), self.first)
            });
            yard.begin();
            let page = yard.page();
            let mut command = self.dressed(runnable, chosen, way, yard);
            command
                .env("SUPERCOV_CPP_TEST", &page)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some((number, name)) = on {
                command
                    .env("SUPERCOV_CPP_MUTANT", number.to_string())
                    .env(crate::strong_driver::ACTIVE_MUTANT, name);
            }
            let mut limits = Limits::of(limit(runnable.took(chosen), way), way == PRIVATE);
            if times > 1 {
                let mut set = command.get_envs();
                if set.any(|(name, value)| name == TUNABLES && value == Some(FILLS.as_ref())) {
                    command.env_remove(TUNABLES);
                }
                limits.wall *= times;
                // What has no mutant does not loop, however busy it is.
                limits.processor = match on {
                    Some(_) => limits.processor * times,
                    None => limits.wall,
                };
            }
            if runnable.command && runnable.spent.get().is_none() {
                // What a script takes that nobody timed.
                limits = Limits::of(UNKNOWN, false);
            }
            let started = Instant::now();
            let ended = self.watch.run(command, limits);
            let time = started.elapsed();
            // fault-site: cpp-judge.page
            let told = fs::read(&page).unwrap_or_default();
            yard.restore();
            let began = told
                .first_chunk()
                .map_or(0, |count| u32::from_le_bytes(*count));
            let text = told.get(5..).unwrap_or_default();
            let text = text.split(|byte| *byte == 0).next().unwrap_or_default();
            let text = String::from_utf8_lossy(text);
            Ran {
                ended,
                time,
                began: began as usize,
                last: text.split_once('\n').map_or("", |(_, name)| name).into(),
            }
        })
    }

    /// The command that runs these tests: in the worker's own copy of their
    /// directory, or in the one they were measured in.
    fn dressed(
        &self,
        runnable: &Runnable,
        chosen: &Chosen,
        way: usize,
        yard: &mut Yard,
    ) -> Command {
        let program = &runnable.program;
        if let Some((name, build)) = &program.judged {
            let mut command = Command::new("ctest");
            let name = regex_escaped(name);
            command
                .args(["-R", &format!("^{name}$")])
                .current_dir(build)
                .env_clear()
                .envs(self.environment.iter().map(|(name, value)| (name, value)));
            return command;
        }
        if program.redirected {
            let mut command = Command::new(&self.command[0]);
            command
                .args(&self.command[1..])
                .current_dir(self.workspace)
                .env_clear()
                .envs(self.environment.iter().map(|(name, value)| (name, value)));
            return command;
        }
        let (arguments, setting) = runnable.arguments(chosen);
        let private = way != ALONE;
        // A script may write where it is told to.
        let mut placed = |value: &str| {
            if private && runnable.script {
                yard.path(value, self.workspace)
            } else {
                value.to_owned()
            }
        };
        let named = Path::new(&arguments[0]);
        let binary = if named.components().count() > 1 {
            program.directory.join(named)
        } else {
            named.to_owned()
        };
        let mut command = Command::new(binary);
        let given = self.environment.iter();
        let given = given.filter(|(name, _)| !name.to_string_lossy().starts_with(OWN));
        #[cfg(unix)]
        std::os::unix::process::CommandExt::arg0(&mut command, &arguments[0]);
        command.env_clear();
        given.for_each(|(name, value)| {
            match value.to_str().filter(|_| runnable.script) {
                Some(value) => command.env(name, placed(value)),
                None => command.env(name, value),
            };
        });
        for argument in &arguments[1..] {
            command.arg(placed(argument));
        }
        for word in &program.environment {
            match word.split_once('=') {
                Some((name, value)) => command.env(name, placed(value)),
                None => command.env_remove(word),
            };
        }
        // What memory a program is given holds, as `FILLED` has it for variables.
        #[cfg(target_os = "linux")]
        if !program
            .environment
            .iter()
            .any(|word| word.starts_with(TUNABLES))
        {
            command.env(TUNABLES, FILLS);
        }
        if let Some((name, value)) = setting {
            command.env(name, value);
        }
        if private {
            command.current_dir(yard.enter(&program.directory));
            for name in ["TMPDIR", "TEST_TMPDIR", "TEMP", "TMP"] {
                command.env(name, yard.temporary());
            }
        } else {
            command.current_dir(&program.directory);
        }
        command
    }

    /// What these tests do in this way without a mutant.
    fn control(&self, at: usize, chosen: &Chosen, way: usize) -> Control {
        let key = (at, chosen.clone(), way);
        let known = |controls: &Mutex<HashMap<_, _>>| {
            controls.lock().expect("the controls").get(&key).cloned()
        };
        if let Some(known) = known(&self.controls) {
            return known;
        }
        let mut ran = self.once(at, chosen, way, None, 1);
        let slow = ran.ended == Ended::TimedOut;
        if slow && !self.results.stopped() {
            // Without a mutant it ends, whenever it does.
            ran = self.once(at, chosen, way, None, LONGEST_YET);
        }
        let why = match &ran.ended {
            Ended::Passed if ran.complete(chosen) => None,
            Ended::Passed => Some("not all of its tests ran".to_owned()),
            Ended::Failed(how) => Some(how.clone()),
            Ended::TimedOut => Some("it took too long".to_owned()),
        };
        let time = ran.time;
        let control = Control { why, slow, time };
        // What a stop ended says nothing of the tests.
        if !self.results.stopped() {
            let mut controls = self.controls.lock().expect("the controls");
            controls.insert(key, control.clone());
        }
        control
    }

    /// How these tests end with the mutant, or nothing where they fail
    /// without it as well; and the way that said so.
    fn run(&self, at: usize, chosen: &Chosen, on: On) -> Result<(Ran, usize), String> {
        let mut why = None;
        let way = self.programs[at].way.load(Ordering::Relaxed);
        let ways = [PRIVATE, ROOMY, ALONE]
            .into_iter()
            .filter(|next| *next >= way);
        let part = chosen.iter().map(|chosen| (Some(chosen.clone()), way));
        let tries = part.chain(ways.map(|way| (None, way)));
        let shown = tries
            .take_while(|_| !self.results.stopped())
            .find_map(|(chosen, way)| {
                let mut ran = self.execute(at, &chosen, way, on);
                if ran.ended != Ended::Passed {
                    let control = self.control(at, &chosen, way);
                    // A machine where the tests take this long may have ended
                    // what only was slow.
                    if ran.ended == Ended::TimedOut && control.slow && control.why.is_none() {
                        ran = self.once(at, &chosen, way, on, LONGEST_YET);
                    }
                    why = control.why;
                }
                let sound = why.is_none() || ran.ended == Ended::Passed;
                (sound && ran.complete(&chosen)).then_some((ran, way))
            });
        if let Some((ran, way)) = shown.filter(|_| !self.results.stopped()) {
            self.programs[at].way.fetch_max(way, Ordering::Relaxed);
            return Ok((ran, way));
        }
        // The next mutant need not find out again.
        self.programs[at].way.fetch_max(ALONE, Ordering::Relaxed);
        Err(why.unwrap_or_else(|| "not all of its tests ran".into()))
    }

    /// A mutant's verdict, and the program and the way that reached it.
    fn verdict(&self, work: &Work, tests: &HashMap<&str, Vec<(usize, usize)>>) -> Settled {
        let started = Instant::now();
        let mut reached = BTreeMap::<usize, BTreeSet<usize>>::new();
        for (program, case) in work.tests.iter().filter_map(|id| tests.get(id)).flatten() {
            reached.entry(*program).or_default().insert(*case);
        }
        let mut runs = Vec::new();
        for (at, cases) in reached {
            let cases = cases.into_iter().collect();
            let these = self.programs[at].runs(cases).into_iter();
            runs.extend(these.map(|(cost, chosen)| (cost, at, chosen)));
        }
        runs.sort_by_key(|(cost, ..)| *cost);
        let name = format!("{}#{}", work.mutant.file, work.mutant.index);
        let on = Some((work.number, name.as_str()));
        let mut out = verdict("survived", "");
        out.reason = None;
        let mut unsound = None;
        let none = runs.is_empty();
        let mut by = None;
        for (_, at, chosen) in runs {
            let program = &self.programs[at].program;
            out.tests += chosen.as_ref().map_or(program.cases.len(), Vec::len) as u64;
            let (ran, way) = match self.run(at, &chosen, on) {
                Ok(ran) => ran,
                Err(why) => {
                    unsound = Some((at, why));
                    continue;
                }
            };
            if ran.ended != Ended::Passed {
                let of_that_name = |case: &&Case| case.name == ran.last;
                let case = program.cases.iter().find(of_that_name);
                let first = chosen.as_ref().map_or(0, |chosen| chosen[0]);
                let case = case.unwrap_or(&program.cases[first]);
                let timed_out = ran.ended == Ended::TimedOut;
                out.status = if timed_out { "timeout" } else { "killed" }.into();
                out.killed_by = Some(case.id.clone());
                by = Some((at, way));
                break;
            }
        }
        if by.is_none()
            && let Some((at, why)) = unsound
        {
            let program = self.programs[at].program.arguments.join(" ");
            out.status = "error".into();
            out.reason = Some(format!("`{program}` also fails without a mutant ({why})"));
        } else if none {
            out.status = "error".into();
            out.reason = Some("nothing says how its tests are run".into());
        }
        out.duration_ms = started.elapsed().as_millis() as u64;
        Settled { verdict: out, by }
    }
}

struct Settled {
    verdict: Verdict,
    by: Option<(usize, usize)>,
}

/// A name as ctest's regular expressions have it.
fn regex_escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for letter in name.chars() {
        if matches!(
            letter,
            '\\' | '.' | '[' | ']' | '(' | ')' | '*' | '+' | '?' | '^' | '$' | '|'
        ) {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

/// Runs `work` and records its verdicts; says how many programs it started.
pub(crate) fn judge(
    pass: &StrongPass,
    workspace: &Path,
    state: &State,
    programs: &[Program],
    work: &[Work],
    results: &Results,
) -> usize {
    // When a program that was not seen itself ran is not known.
    let seen = programs.iter().map(|program| program.began);
    let first = seen.filter(|began| *began > 0).min();
    let first = SystemTime::UNIX_EPOCH + Duration::from_nanos(first.unwrap_or_default());
    let inherited =
        crate::rust_runtime::measured_environment(std::env::vars_os(), None, &pass.run_id);
    let yards = pass.strong.results.with_file_name("yards");
    let judge = Judge {
        programs: runnables(programs),
        watch: Watch::default(),
        yards: yards.clone(),
        workers: AtomicUsize::new(0),
        first,
        workspace,
        command: &pass.command,
        environment: environment(state, inherited),
        commands: Mutex::new(()),
        controls: Mutex::default(),
        results,
        runs: AtomicUsize::new(0),
    };
    let mut tests = HashMap::<&str, Vec<(usize, usize)>>::new();
    let cases = judge
        .programs
        .iter()
        .enumerate()
        .flat_map(|(at, runnable)| {
            let cases = runnable.program.cases.iter().enumerate();
            cases.map(move |(case, known)| (known.id.as_str(), (at, case)))
        });
    for (id, place) in cases {
        tests.entry(id).or_default().push(place);
    }
    let over = std::sync::atomic::AtomicBool::new(false);
    let workers = crate::go_strong::workers();
    let settle = |these: &[usize]| {
        let next = AtomicUsize::new(0);
        let settled = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            let worker = |_| {
                crate::threads::spawn_scoped(scope, || {
                    let mine = || these.get(next.fetch_add(1, Ordering::Relaxed));
                    let mine = std::iter::from_fn(mine).take_while(|_| !results.stopped());
                    mine.for_each(|at| {
                        let done = judge.verdict(&work[*at], &tests);
                        results.record(&work[*at].mutant.id, &done.verdict);
                        settled.lock().expect("the verdicts").push((*at, done.by));
                    });
                })
            };
            drop(
                (0..workers.min(these.len()))
                    .map(worker)
                    .collect::<Vec<_>>(),
            );
        });
        settled.into_inner().expect("the verdicts")
    };
    std::thread::scope(|scope| {
        let _watch = crate::threads::spawn_scoped(scope, || judge.watch.patrol(&over));
        let settled = settle(&(0..work.len()).collect::<Vec<_>>());
        // A kill from before its program was found to need another way may be
        // the doing of what ran beside it.
        let again = settled.into_iter().filter(|(_, by)| {
            by.is_some_and(|(at, way)| way < judge.programs[at].way.load(Ordering::Relaxed))
        });
        settle(&again.map(|(at, _)| at).collect::<Vec<_>>());
        over.store(true, Ordering::Relaxed);
    });
    if !crate::strong_driver::keeps_work_directories(std::env::var_os(crate::strong_driver::KEEP)) {
        // fault-site: cpp-judge.yards
        let _ = fs::remove_dir_all(&yards);
    }
    judge.runs.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::strong_driver::STOPPED_AT;

    fn program(framework: usize, arguments: &[&str], cases: &[(&str, u64)]) -> Program {
        let cases = cases.iter().map(|(name, microseconds)| Case {
            id: format!("suite::{name}"),
            name: (*name).to_owned(),
            microseconds: *microseconds,
        });
        Program {
            arguments: arguments.iter().map(|word| (*word).to_owned()).collect(),
            directory: "/w".into(),
            framework,
            milliseconds: 1,
            cases: cases.collect(),
            ..Program::default()
        }
    }

    fn only(program: Program) -> Runnable {
        let mut all = runnables(&[program]);
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    #[test]
    fn processes_of_one_program_are_one_with_all_their_tests() {
        let each = [
            (GOOGLETEST, "--gtest_filter=A.one", "--gtest_filter=A.two"),
            (DOCTEST, "-tc=A.one", "--test-case=A.two"),
            (CATCH2, "A.one", "A.two"),
            (BOOST, "--run_test=A/one", "-tA/two"),
            (CPPUTEST, "-sgA", "-nother"),
        ];
        for (framework, one, two) in each {
            let programs = [
                program(framework, &["t", one], &[("A.one", 5)]),
                program(framework, &["t", two], &[("A.two", 5)]),
                program(framework, &["t", two], &[("A.two", 5)]),
                program(framework, &["t", "--other", two], &[("A.two", 5)]),
                program(framework, &["t"], &[]),
            ];
            let all = runnables(&programs);
            assert_eq!(all.len(), 2, "{one}");
            assert_eq!(all[0].program.arguments, ["t"]);
            assert_eq!(all[0].program.cases.len(), 2);
            assert_eq!(all[0].whole, None);
            assert_eq!(all[1].program.arguments, ["t", "--other"]);
        }
        let twice = ["one", "two"].map(|name| program(0, &["t"], &[(name, 5)]));
        assert_eq!(
            runnables(&twice)[0].whole.as_deref(),
            Some(&["t".to_owned()][..])
        );
        assert!(runnables(&[]).is_empty());
        for (words, takes) in [
            (&["t", "-r", "xml"][..], true),
            (&["t", "-x=1", "a"], false),
            (&["t", "a"], false),
        ] {
            let words = words.iter().map(|word| (*word).to_owned());
            assert_eq!(takes_names(CATCH2, &words.collect::<Vec<_>>()), takes);
        }
        let boost = ["t", "--run_test", "A", "-l", "all", "--", "-t", "x"];
        let boost = only(program(BOOST, &boost, &[("A/one", 1)]));
        assert_eq!(boost.program.arguments, ["t", "-l", "all", "--", "-t", "x"]);
        let cpputest = program(CPPUTEST, &["t", "-sg", "A", "-v", "-sn"], &[("A.one", 1)]);
        assert_eq!(only(cpputest).program.arguments, ["t", "-v"]);
        // Of several tests in one process of Catch2, no word is known to be one.
        let several = program(CATCH2, &["t", "a"], &[("a", 1), ("b", 1)]);
        let several = only(several);
        assert_eq!(several.program.arguments, ["t", "a"]);
        assert!(!several.selects);
        assert!(only(program(CATCH2, &["t", "-r", "xml"], &[("a", 1), ("b", 1)])).selects);
        assert!(!only(program(0, &["t"], &[("t", 1)])).selects);
    }

    #[test]
    fn a_framework_is_told_the_tests_in_its_own_words() {
        let told = |framework: usize, names: &[(&str, u64)]| {
            let runnable = only(program(framework, &["t"], names));
            assert_eq!(runnable.arguments(&None), (vec!["t".to_owned()], None));
            runnable.arguments(&Some((0..names.len() - 1).collect()))
        };
        let names = [("a, b[1]", 1), ("c", 1), ("d", 1)];
        assert_eq!(told(GOOGLETEST, &names).1.unwrap().1, "a, b[1]:c");
        assert_eq!(told(CATCH2, &names).0[1], "a\\, b\\[1\\],c");
        assert_eq!(told(DOCTEST, &names).0[1], "--test-case=a? b[1],c");
        let (_, setting) = told(UNITY, &names);
        assert_eq!(setting, Some(("SUPERCOV_CPP_TESTS", "a, b[1]\nc".into())));
        assert_eq!(told(0, &names), (vec!["t".to_owned()], None));
        let names = [("a/one", 1), ("two", 1), ("d", 1)];
        let boost = ["t", "--run_test=a/one", "--run_test=two"];
        assert_eq!(told(BOOST, &names).0, boost);
        let names = [("A.one", 1), ("B.two", 1), ("B.d", 1)];
        let cpputest = ["t", "-sg", "A", "-sn", "one", "-sg", "B", "-sn", "two"];
        assert_eq!(told(CPPUTEST, &names).0, cpputest);
        // Too many to name: all of them run.
        let long = "x".repeat(LONGEST);
        let long = only(program(GOOGLETEST, &["t"], &[(&long, 1), ("a", 1)]));
        assert_eq!(long.arguments(&Some(vec![0])).1, None);
        assert_eq!(long.runs(vec![0])[0].1, None);
    }

    #[test]
    fn the_quickest_tests_run_first_and_ever_more_of_them_together() {
        let cases = [("slow", 90_000), ("a", 1_000), ("b", 1_000), ("c", 9_000)];
        let runnable = only(program(GOOGLETEST, &["t"], &cases));
        let runs = runnable.runs(vec![0, 1, 2, 3]);
        let chosen = runs.iter().map(|(_, chosen)| chosen.clone().unwrap());
        assert_eq!(chosen.collect::<Vec<_>>(), [vec![1, 2], vec![3], vec![0]]);
        assert!(runs.windows(2).all(|pair| pair[0].0 < pair[1].0));
        // All the tests there are is the program as the command ran it.
        let few = only(program(GOOGLETEST, &["t"], &[("a", 1), ("b", 1)]));
        assert_eq!(few.runs(vec![0, 1])[0].1, None);
        // One that alone takes longer than the first run is to take.
        assert_eq!(runnable.runs(vec![0]).len(), 1);
        assert_eq!(runnable.runs(vec![])[0].1, Some(vec![]));
        // Those of several processes are told by name, all of them too.
        let programs = ["one", "two"].map(|name| {
            let filter = format!("--gtest_filter={name}");
            program(GOOGLETEST, &["t", &filter], &[(name, 1)])
        });
        let both = &runnables(&programs)[0];
        assert_eq!(both.runs(vec![0, 1])[0].1, Some(vec![0, 1]));
        assert_eq!(both.arguments(&None).1.unwrap().1, "one:two");
        let whole = only(program(0, &["t"], &[("t", 1)]));
        assert_eq!(whole.runs(vec![0]).len(), 1);
    }

    #[test]
    fn a_name_is_itself_to_ctest() {
        assert_eq!(regex_escaped("a.b[1]+(c|d)"), r"a\.b\[1\]\+\(c\|d\)");
        assert_eq!((regex_escaped(""), escaped("")), Default::default());
    }

    #[test]
    fn a_run_that_left_tests_out_shows_nothing_by_passing() {
        let ran = |ended, began| Ran {
            time: Duration::ZERO,
            ended,
            began,
            last: String::new(),
        };
        assert!(ran(Ended::Passed, 2).complete(&Some(vec![3, 4])));
        assert!(!ran(Ended::Passed, 1).complete(&Some(vec![3, 4])));
        assert!(ran(Ended::Passed, 0).complete(&None));
        assert!(ran(Ended::Failed(String::new()), 1).complete(&Some(vec![3, 4])));
    }

    /// Judges one mutant with each of `programs`, which are scripts that a
    /// framework's tests are said to be in, and says what was recorded.
    #[cfg(unix)]
    fn judged(name: &str, programs: &[(&str, &[&str])], stopped: bool) -> Vec<String> {
        judged_with(name, programs, (1, 1), stopped)
    }

    /// The same with programs that took so many milliseconds and have so many
    /// tests, one of which reached the mutant. `@` in a script is the
    /// directory of the results.
    #[cfg(unix)]
    fn judged_with(
        name: &str,
        programs: &[(&str, &[&str])],
        (milliseconds, tests): (u64, usize),
        stopped: bool,
    ) -> Vec<String> {
        let root = std::env::temp_dir();
        let root = root.join(format!("supercov-cpp-judge-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b/c/w")).unwrap();
        let results = root.join("results.jsonl");
        if stopped {
            std::fs::write(root.join(STOPPED_AT), "").unwrap();
        }
        let pass = StrongPass {
            root: root.clone(),
            command: vec!["make".into()],
            run_id: "run-1".into(),
            watchdog_program: None,
            strong: crate::strong_driver::StrongRun {
                plan: root.join("plan"),
                results: results.clone(),
            },
        };
        let began = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let programs = programs
            .iter()
            .enumerate()
            .map(|(at, (script, environment))| {
                (
                    at,
                    script.replace('@', &root.to_string_lossy()),
                    environment,
                )
            })
            .map(|(at, script, environment)| Program {
                milliseconds,
                directory: root.join("a/b/c/w"),
                began: u64::try_from(began.as_nanos()).unwrap(),
                environment: environment.iter().map(|word| (*word).to_owned()).collect(),
                ..program(
                    GOOGLETEST,
                    &["sh", "-c", &script, "sh"],
                    &[(at.to_string().as_str(), 1), ("other", 1)][..tests],
                )
            });
        let mut programs = programs.collect::<Vec<_>>();
        // What nothing is known of but its test.
        programs.push(Program {
            cases: Vec::new(),
            ..Program::default()
        });
        let mutants = (0..programs.len()).map(|at| {
            let mutant = serde_json::json!({"id": format!("a.c:{at}"), "file": "a.c", "index": at});
            serde_json::from_value(mutant).unwrap()
        });
        let mutants = mutants.collect::<Vec<crate::cpp_strong::PlanMutant>>();
        let tests = (0..programs.len())
            .map(|at| format!("suite::{at}"))
            .collect::<Vec<_>>();
        let work = mutants.iter().zip(&tests).map(|(mutant, test)| Work {
            mutant,
            number: 7,
            tests: vec![test],
        });
        let file = std::fs::File::create(&results).unwrap();
        let to = Results::to(file, &results);
        let state = State(root.join("state"));
        judge(
            &pass,
            &root,
            &state,
            &programs,
            &work.collect::<Vec<_>>(),
            &to,
        );
        let said = std::fs::read_to_string(&results).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let mut said = said
            .lines()
            .map(|line| {
                let line = serde_json::from_str::<serde_json::Value>(line).unwrap();
                let reason = line["reason"].as_str().unwrap_or_default();
                let reason = reason.rsplit_once('(').map_or(reason, |(_, why)| why);
                format!(
                    "{} {} {reason}",
                    line["id"].as_str().unwrap(),
                    line["status"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>();
        said.sort();
        said.dedup();
        said
    }

    #[cfg(unix)]
    #[test]
    fn a_mutant_went_as_the_programs_of_its_tests_do() {
        // Says that so many tests began.
        let began = r"printf '\001\000\000\000\000a\n0\000' > $SUPERCOV_CPP_TEST; ";
        let busy = "[ -z \"$SUPERCOV_CPP_MUTANT\" ] || while :; do :; done";
        let killed = format!("{began} [ -z \"$SUPERCOV_CPP_MUTANT$GONE\" ]");
        let timed_out = format!("{began} {busy}");
        let all = judged(
            "verdicts",
            &[
                (&killed, &["GONE"]),
                (began, &[]),
                (&timed_out, &["GLIBC_TUNABLES=none"]),
                (&timed_out, &[]),
                ("exit 3", &[]),
            ],
            false,
        );
        assert_eq!(
            all,
            [
                "a.c:0 killed ",
                "a.c:1 survived ",
                "a.c:2 timeout ",
                "a.c:3 timeout ",
                "a.c:4 error exit status: 3)",
                "a.c:5 error nothing says how its tests are run",
            ]
        );
        assert_eq!(
            judged("stopped", &[(began, &[])], true),
            Vec::<String>::new()
        );
        // One that took longer has time enough the first time.
        assert_eq!(
            judged_with("longer", &[(&timed_out, &[])], (30, 1), false)[0],
            "a.c:0 timeout "
        );
        assert_eq!(
            judged("nothing", &[], false),
            ["a.c:0 error nothing says how its tests are run"]
        );
    }

    /// `$n` is the times it was started.
    #[cfg(unix)]
    const COUNTS: &str = "echo >> @/n; n=$(($(wc -l < @/n))); ";

    /// What fails, takes long or leaves tests out without a mutant too says
    /// nothing of one, unless another way or more time shows it.
    #[cfg(unix)]
    #[test]
    fn a_mutant_is_judged_by_what_its_tests_do_without_it() {
        let began = r"printf '\001\000\000\000\000a\n0\000' > $SUPERCOV_CPP_TEST; ";
        let cases = [
            // It waits longer than a run may the first time.
            (
                "waits",
                format!("{began} sleep 2.2"),
                &["a.c:0 survived "][..],
            ),
            (
                "leaves-out",
                "[ -z \"$SUPERCOV_CPP_MUTANT\" ]".into(),
                &["a.c:0 killed "],
            ),
            ("leaves-out-both", "exit 0".into(), &["a.c:0 survived "]),
            // The first two starts are of the way that shares the least.
            (
                "another-way",
                format!("{began}{COUNTS} [ $n -gt 2 ]"),
                &["a.c:0 survived "],
            ),
            // A stop in its first run, and in the longest it is given.
            (
                "stops-at-first",
                format!("{COUNTS} [ $n -lt 1 ] || : > @/{STOPPED_AT}; while :; do :; done"),
                &[],
            ),
            (
                "stops-at-last",
                format!(
                    "{COUNTS} [ $n -lt 4 ] || {{ : > @/{STOPPED_AT}; exit 3; }}; while :; do :; done"
                ),
                &[],
            ),
            (
                "stops-and-passes",
                format!("{began} : > @/{STOPPED_AT}"),
                &[],
            ),
        ];
        crate::threads::parallel_map_up_to(&cases, cases.len(), |(name, script, said)| {
            // Those that leave a test out are run with all of them then.
            let tests = if name.starts_with("leaves") { 2 } else { 1 };
            // One that took long is not run for longer before it is known to
            // take that long without the mutant.
            let took = if *name == "waits" { 25 } else { 1 };
            let mut all = judged_with(name, &[(script, &[])], (took, tests), false);
            // The other mutant is judged beside it.
            all.retain(|line| line.starts_with("a.c:0"));
            assert_eq!(all, *said, "{name}");
        });
    }
}
