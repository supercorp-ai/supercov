//! The strong pass for C# (`docs/design/csharp-mutation.md`): every mutant a
//! plan runs, in tests that are compiled once.
//!
//! The compiler that measured the project compiles each of its projects
//! again, from what the last build asked of it, with the plan's mutants in
//! the code, each behind a switch (`runtime/csharp/compiler/Strong.cs`). They
//! go into a copy of what each project's tests run from, and a process there
//! runs the tests with one mutant after another
//! (`runtime/csharp/worker/Worker.cs`): no build, no start of a test runner
//! for each.
//!
//! The tests are first run without a mutant, twice, the second time in the
//! opposite order. That says which mutants each test reaches, and which are
//! in code that runs once, for whichever test comes first: any test may
//! depend on what such code made, so those get every test, in a copy of the
//! code that nothing ran in before.
//!
//! A pass told to stop (`stopped-at` beside its results) judges nothing more,
//! and leaves the rest for the next one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::csharp_map::{Build, Places};
use crate::csharp_run::{BuiltCopy, DirectCSharpRunRequest, built_copy, inherited};
use crate::csharp_tools::{Service, joined_one_way};
use crate::csharp_worker::{Answer, Said, Tests, Worker};
use crate::fault_fs as fs;
use crate::lifecycle::ProjectLock;
use crate::strong_driver::{PHASE, STOPPED_AT, StrongPass};
use crate::strong_plan::Verdict;
use crate::workspace::canonicalize_simplified;

// ---- the plan

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    tests: Vec<PlanTest>,
    mutants: Vec<PlanMutant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanTest {
    /// `<assembly>::<name>`.
    id: String,
    #[serde(default)]
    runnable: bool,
}

impl PlanTest {
    fn split(&self) -> (&str, &str) {
        self.id.split_once("::").unwrap_or(("", &self.id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanMutant {
    id: String,
    file: String,
    #[serde(default)]
    decided: Option<Value>,
    #[serde(default)]
    candidates: Vec<PlanCandidate>,
}

#[derive(Deserialize)]
struct PlanCandidate {
    test: usize,
}

impl PlanMutant {
    /// Where it is, its mutator and what it puts there, as its id says them:
    /// `<file>:<line>:<column>-<line>:<column>:<mutator>:<replacement>`.
    fn place(&self) -> Option<([u32; 4], &str, &str)> {
        let rest = self.id.strip_prefix(&self.file)?.strip_prefix(':')?;
        let (line, rest) = rest.split_once(':')?;
        let (column, rest) = rest.split_once('-')?;
        let (end_line, rest) = rest.split_once(':')?;
        let (end, rest) = rest.split_once(':')?;
        let (mutator, replacement) = rest.split_once(':')?;
        let at = [line, column, end_line, end].map(|number| number.parse().ok());
        let [Some(line), Some(column), Some(end_line), Some(end)] = at else {
            return None;
        };
        Some(([line, column, end_line, end], mutator, replacement))
    }

    fn line(&self) -> u32 {
        self.place().map_or(0, |(at, ..)| at[0])
    }
}

/// The name of a test without the number that tells it from others of the
/// same name.
fn unnumbered(name: &str) -> &str {
    let number = name.strip_suffix(']').and_then(|name| {
        let (name, number) = name.rsplit_once(" [")?;
        number
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then_some(name)
    });
    number.unwrap_or(name)
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(path: &Path) -> impl Fn(std::io::Error) -> String {
    let path = path.display().to_string();
    move |error| format!("{path}: {error}")
}

// ---- the pass

struct Pass<'a> {
    request: &'a StrongPass,
    plan: Plan,
    /// Where it keeps its files.
    work: PathBuf,
    results: Mutex<std::fs::File>,
    /// How many processes were started.
    processes: AtomicUsize,
}

impl Pass<'_> {
    fn beside(&self, name: &str) -> PathBuf {
        self.request.strong.results.with_file_name(name)
    }

    fn stopped(&self) -> bool {
        self.beside(STOPPED_AT).exists()
    }

    /// Says what it does while it judges no mutant.
    fn phase(&self, doing: Option<String>) {
        let path = self.beside(PHASE);
        let _ = match doing {
            Some(doing) => fs::write(path, doing),
            None => fs::remove_file(path),
        };
    }

    fn record(&self, mutant: &PlanMutant, verdict: &Verdict) {
        if self.stopped() {
            return;
        }
        let mut line = serde_json::to_value(verdict).expect("plain data serializes");
        line["id"] = mutant.id.clone().into();
        // A line that is not there has the mutant run again.
        let _ = fs::write_all(&mut held(&self.results), format!("{line}\n").as_bytes());
    }

    fn worker(&self, tests: &Tests) -> Result<Worker, String> {
        Worker::start(tests, self.processes.fetch_add(1, Ordering::Relaxed))
    }
}

fn verdict(status: &str, reason: impl Into<Option<String>>) -> Verdict {
    Verdict {
        status: status.to_owned(),
        killed_by: None,
        tests: 0,
        duration_ms: 0,
        reason: reason.into(),
    }
}

/// Runs a plan's C# mutants, and writes a verdict for each to its results.
pub(crate) fn run_strong_csharp(
    request: &StrongPass,
    diagnostics: &mut dyn Write,
) -> Result<i32, String> {
    // A signal that stops Supercov stops every process the pass started.
    let _guard = crate::child_signal_guard::ChildSignalGuard::install();
    let strong = &request.strong;
    // fault-site: csharp-strong.plan
    let plan = fs::read(&strong.plan).map_err(failed(&strong.plan))?;
    let mut plan =
        serde_json::from_slice::<Plan>(&plan).map_err(|error| format!("the plan: {error}"))?;
    plan.mutants.retain(|mutant| mutant.decided.is_none());
    if plan.mutants.is_empty() {
        return Ok(0);
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // fault-site: csharp-strong.results
    let results = fs::open_with(&options, &strong.results).map_err(failed(&strong.results))?;
    let root = canonicalize_simplified(&request.root).map_err(failed(&request.root))?;
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let started_at = format!("unix-ms-{}", since.map_or(0, |since| since.as_millis()));
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &started_at)
        .map_err(|error| error.to_string())?;
    let work = canonicalize_simplified(strong.results.with_file_name(""));
    let work = work.map_err(failed(&strong.results))?;
    let pass = Pass {
        request,
        plan,
        work: joined_one_way(&work.join("csharp")),
        results: Mutex::new(results),
        processes: AtomicUsize::new(0),
    };
    let done = run_mutants(&pass, &root, &lock, diagnostics);
    pass.phase(None);
    let release = lock.release().map_err(|error| error.to_string());
    done.and(release).map(|()| 0)
}

fn run_mutants(
    pass: &Pass,
    root: &Path,
    lock: &ProjectLock,
    diagnostics: &mut dyn Write,
) -> Result<(), String> {
    let started = Instant::now();
    pass.phase(Some("building the project".into()));
    let program = pass.request.watchdog_program.clone();
    let request = DirectCSharpRunRequest {
        root: root.to_owned(),
        command: pass.request.command.clone(),
        run_id: pass.request.run_id.clone(),
        started_at: String::new(),
        program: program.unwrap_or_else(|| "supercov".into()),
    };
    let BuiltCopy {
        copy,
        service,
        builds,
    } = built_copy(&request, lock, &pass.work, diagnostics)?;
    let mutants = pass.plan.mutants.len();
    pass.phase(Some(format!(
        "compiling {mutants} mutant(s) into the project"
    )));
    let suites = suites(&builds);
    let switched = switch(pass, &service, &copy, &builds, &suites);
    let _directories = Directories(suites.iter().map(Suite::own_directory).collect());
    let projects = crate::threads::parallel_map(&suites, |suite| {
        suite.tests(pass, &service, &builds, &switched)
    });
    drop(service);
    let compiled = started.elapsed();
    if pass.stopped() {
        return Ok(());
    }
    pass.phase(Some("running the tests without a mutant".into()));
    let recorded = crate::threads::parallel_map_up_to(&projects, workers(), |tests| {
        let tests = tests.as_ref().map_err(Clone::clone)?;
        Project::recorded(pass, tests)
    });
    if pass.stopped() {
        return Ok(());
    }
    let (mut ready, mut lost) = (Vec::new(), Vec::new());
    for (suite, recorded) in suites.iter().zip(recorded) {
        match recorded {
            Ok(project) => ready.push(project),
            Err(why) => {
                let name = &suite.name;
                let _ = writeln!(
                    diagnostics,
                    "[supercov] {name}: its tests do not run with mutants: {why}"
                );
                lost.push((name.clone(), why));
            }
        }
    }
    let _ = writeln!(
        diagnostics,
        "[supercov] strong pass: {mutants} mutant(s) in one build, compiled in {:.1} s; {} test(s) run without a mutant in {:.1} s",
        compiled.as_secs_f64(),
        ready
            .iter()
            .map(|project| project.cases.len())
            .sum::<usize>(),
        (started.elapsed() - compiled).as_secs_f64(),
    );
    for project in &ready {
        project.say_failing(pass, diagnostics);
    }
    pass.phase(None);
    let queue = Queue::of(pass, &switched, &ready, &lost);
    queue.run(pass, &ready);
    Ok(())
}

/// How many processes run tests at once, unless they leave the machine idle.
fn workers() -> usize {
    crate::go_strong::workers()
}

// ---- which tests run, and with what

/// A project with tests, as it was built for one of its frameworks.
struct Suite {
    build: usize,
    name: String,
    /// What it runs from.
    directory: PathBuf,
    /// The builds of the project's own code in there, its own among them.
    uses: Vec<usize>,
}

/// A framework's version, where its tests run on .NET as it is now: the .NET
/// Framework's (`net48`) and .NET Standard's are none.
fn version(framework: &str) -> Option<(u32, u32)> {
    let version = framework.strip_prefix("net")?;
    let version = version.strip_prefix("coreapp").unwrap_or(version);
    let version = version.split('-').next().unwrap_or_default();
    let (major, minor) = version.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The projects with tests, each as it is built for the newest framework it
/// has, and the builds that each runs with.
fn suites(builds: &[Build]) -> Vec<Suite> {
    let mut newest = BTreeMap::<&str, usize>::new();
    for (index, build) in builds.iter().enumerate().filter(|(_, build)| build.tests) {
        let known = newest.entry(&build.project).or_insert(index);
        if version(&build.framework) > version(&builds[*known].framework) {
            *known = index;
        }
    }
    let mut named = BTreeMap::<&str, Vec<usize>>::new();
    for (index, build) in builds.iter().enumerate() {
        named.entry(&build.assembly).or_default().push(index);
    }
    let suites = newest.into_values().map(|index| {
        let tests = &builds[index];
        let directory = tests.output.clone();
        // A project that is built for several frameworks has one of them
        // there: the one its library is the same as.
        let used = named.iter().filter_map(|(assembly, all)| {
            let library = format!("{assembly}.dll");
            let there = directory.join(&library);
            if !there.is_file() {
                return None;
            }
            if let [only] = all[..] {
                return Some(only);
            }
            let there = fs::read(there).unwrap_or_default();
            let is_it = |build: &&usize| {
                let made = builds[**build].map.with_file_name(&library);
                fs::read(made).is_ok_and(|made| made == there)
            };
            let same = all.iter().find(is_it);
            // What a build changed after it was compiled is no longer.
            let near = || {
                let of = |build: &&usize| builds[**build].framework == tests.framework;
                all.iter().find(of).or(all.last())
            };
            same.or_else(near).copied()
        });
        Suite {
            build: index,
            name: tests.assembly.clone(),
            uses: used.collect(),
            directory,
        }
    });
    suites.collect()
}

/// The directories a pass made in the copy, which go with it.
struct Directories(Vec<PathBuf>);

impl Drop for Directories {
    fn drop(&mut self) {
        for directory in &self.0 {
            // On Windows a process holds its files for a moment after it.
            let _ = crate::workspace::patiently(|| std::fs::remove_dir_all(directory));
        }
    }
}

fn copy_directory(from: &Path, to: &Path) -> Result<(), String> {
    // fault-site: csharp-strong.copy-directory.create
    fs::create_dir_all(to).map_err(failed(to))?;
    // fault-site: csharp-strong.copy-directory.read
    let entries = fs::read_dir(from).map_err(failed(from))?;
    entries.flatten().try_for_each(|entry| {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            return copy_directory(&from, &to);
        }
        // fault-site: csharp-strong.copy-directory.copy
        fs::copy(&from, &to).map(drop).map_err(failed(&to))
    })
}

impl Suite {
    /// Where it runs with mutants: beside its own place, as tests look for
    /// files from there.
    fn own_directory(&self) -> PathBuf {
        let mut name = self.directory.file_name().unwrap_or_default().to_owned();
        name.push(".supercov");
        self.directory.with_file_name(name)
    }

    /// Readies that place.
    fn tests(
        &self,
        pass: &Pass,
        service: &Service,
        builds: &[Build],
        switched: &Switched,
    ) -> Result<Tests, String> {
        let build = &builds[self.build];
        let runs = format!("{}.runtimeconfig.json", self.name);
        if !self.directory.join(runs).is_file() {
            return Err(format!(
                "they are built for {}, and mutants run on .NET 5 and later",
                build.framework
            ));
        }
        let to = self.own_directory();
        // One that a pass left which was ended.
        let _ = std::fs::remove_dir_all(&to);
        copy_directory(&self.directory, &to)?;
        for used in &self.uses {
            let made = switched.libraries[used].as_ref();
            let made = made.map_err(|why| format!("{}: {why}", builds[*used].project))?;
            copy_directory(made, &to)?;
        }
        let own = self.uses.iter().filter(|used| **used != self.build);
        let mut environment = inherited(&pass.request.run_id);
        let ours = [
            // The highest number there is.
            (
                "SUPERCOV_CSHARP_MUTANTS",
                pass.plan.mutants.len().to_string(),
            ),
            // Code that runs for a moment is not worth watching.
            ("DOTNET_TieredPGO", "0".into()),
            ("DOTNET_gcServer", "0".into()),
            // A mutant can have a test take all the memory there is: 2 GB.
            ("DOTNET_GCHeapHardLimit", "80000000".into()),
        ];
        let is_ours = |name: &std::ffi::OsString| ours.iter().any(|(own, _)| name == own);
        environment.retain(|(name, _)| !is_ours(name));
        environment.extend(ours.map(|(name, value)| (name.into(), value.into())));
        Ok(Tests {
            dotnet: service.dotnet(&build.map)?,
            directory: to,
            assembly: self.name.clone(),
            own: own.map(|used| builds[*used].assembly.clone()).collect(),
            environment,
            logs: pass.work.clone(),
        })
    }
}

/// What became of the mutants in the build.
#[derive(Default)]
struct Switched {
    /// Where each build's library with mutants is, or why it is not.
    libraries: BTreeMap<usize, Result<PathBuf, String>>,
    /// The numbers of the mutants that are in one.
    placed: HashSet<usize>,
    /// Those the compiler refuses, and why.
    refused: HashMap<usize, String>,
    /// Those of a project that does not compile with its mutants, and why.
    broken: HashMap<usize, String>,
}

/// What the compiler reports of a project.
#[derive(Default, Deserialize)]
struct Report {
    has: Vec<usize>,
    dropped: Vec<(usize, String)>,
}

/// Compiles every project that tests run with again, with its mutants in it.
/// A mutant's number is its place in the plan, from 1.
fn switch(
    pass: &Pass,
    service: &Service,
    copy: &Path,
    builds: &[Build],
    suites: &[Suite],
) -> Switched {
    let mut rows = BTreeMap::<String, Vec<Value>>::new();
    let numbered = pass.plan.mutants.iter().enumerate();
    numbered.for_each(|(index, mutant)| {
        if let Some(([line, column, end_line, end], mutator, replacement)) = mutant.place() {
            let row = json!([index + 1, line, column, end_line, end, mutator, replacement]);
            rows.entry(mutant.file.clone()).or_default().push(row);
        }
    });
    let files = rows.keys().cloned().collect::<Vec<_>>();
    let places = Places::new(copy, &files);
    let used = suites.iter().flat_map(|suite| &suite.uses);
    let used = used.copied().collect::<BTreeSet<_>>();
    let used = used.into_iter().collect::<Vec<_>>();
    let made = crate::threads::parallel_map_up_to(&used, workers(), |index| {
        let build = &builds[*index];
        let place = pass.work.join(format!("switched-{index}"));
        let compile = |planned: &BTreeMap<&str, &Vec<Value>>| -> Result<Report, String> {
            // fault-site: csharp-strong.switch.create-dir-all
            fs::create_dir_all(&place).map_err(failed(&place))?;
            let beside = |name: &str| pass.work.join(format!("switched-{index}.{name}"));
            let (plan, report) = (beside("plan.json"), beside("report.json"));
            let planned = serde_json::to_vec(planned).expect("plain data serializes");
            // fault-site: csharp-strong.switch.write
            fs::write(&plan, planned).map_err(failed(&plan))?;
            let work = ["switch".to_owned()].into_iter();
            let paths = [&plan, &place, &report, &build.output];
            let work = work.chain(paths.map(|path| path.display().to_string()));
            service.again(&build.map, &work.collect::<Vec<_>>())?;
            // fault-site: csharp-strong.switch.report
            let report = fs::read(&report).map_err(failed(&report))?;
            serde_json::from_slice(&report).map_err(|error| error.to_string())
        };
        let planned = build.files.iter().filter_map(|built| {
            let file = places.source(&built.path)?;
            Some((built.path.as_str(), &rows[file]))
        });
        let planned = planned.collect::<BTreeMap<_, _>>();
        let compiled = compile(&planned);
        let without = match &compiled {
            // Its tests can still find what is wrong with another project.
            Err(why) if !planned.is_empty() => Some(why.clone()),
            _ => None,
        };
        let library = match &without {
            Some(_) => compile(&BTreeMap::new()).map(drop),
            None => compiled.as_ref().map(drop).map_err(Clone::clone),
        };
        let numbers = planned.values().flat_map(|rows| rows.iter());
        let numbers = numbers
            .filter_map(|row| row[0].as_u64())
            .map(|it| it as usize);
        let broken = without.map(|why| (numbers.collect::<Vec<_>>(), why));
        (
            library.map(|()| place),
            compiled.unwrap_or_default(),
            broken,
        )
    });
    let mut switched = Switched::default();
    for (index, (library, report, broken)) in used.into_iter().zip(made) {
        switched.libraries.insert(index, library);
        let refused = report.dropped.into_iter().collect::<HashMap<_, _>>();
        let placed = report.has.into_iter();
        let placed = placed.filter(|number| !refused.contains_key(number));
        switched.placed.extend(placed);
        switched.refused.extend(refused);
        let (numbers, why) = broken.unwrap_or_default();
        let broken = numbers.into_iter().map(|number| (number, why.clone()));
        switched.broken.extend(broken);
    }
    switched
}

// ---- the tests without a mutant

/// A test as the worker names it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Case {
    r#type: String,
    method: String,
    name: String,
}

/// What one run of all tests recorded.
#[derive(Deserialize)]
struct Recorded {
    cases: Vec<Case>,
    seconds: Vec<f64>,
    /// How often loops turned in each.
    turns: Vec<i64>,
    /// The mutants each reached.
    reach: Vec<Vec<usize>>,
    /// Groups of tests, and what was reached for all of one.
    groups: Vec<(Vec<usize>, Vec<usize>)>,
    /// What was reached for all tests.
    outside: Vec<usize>,
    /// The names of those that failed.
    failed: Vec<String>,
}

impl Recorded {
    /// The tests that reached each of `mutants` mutants.
    fn reached(&self, mutants: usize) -> Vec<Vec<usize>> {
        let mut reached = vec![Vec::new(); mutants + 1];
        for (test, numbers) in self.reach.iter().enumerate() {
            numbers
                .iter()
                .for_each(|number| reached[*number].push(test));
        }
        for (tests, numbers) in &self.groups {
            for number in numbers {
                reached[*number].extend(tests);
            }
        }
        reached.iter_mut().for_each(|tests| {
            tests.sort_unstable();
            tests.dedup();
        });
        reached
    }
}

/// The tests a mutant is tried with.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Choice {
    /// It is in code that runs once: every test is tried, in a copy of the
    /// code that nothing ran in before.
    all: bool,
    /// Those that reached it.
    likely: Vec<usize>,
}

impl Choice {
    fn is_none(&self) -> bool {
        !self.all && self.likely.is_empty()
    }
}

/// How each mutant is tried, from the tests' run in their own order and that
/// in the opposite one.
fn choices(own: &Recorded, opposite: &Recorded, mutants: usize) -> Vec<Choice> {
    let outside = own.outside.iter().chain(&opposite.outside);
    let outside = outside.copied().collect::<HashSet<_>>();
    let reached = own.reached(mutants).into_iter();
    let choices = reached.zip(opposite.reached(mutants)).enumerate();
    let choices = choices.map(|(number, (own, opposite))| {
        // Another test reached it when another ran first: it runs once.
        let all = outside.contains(&number) || own != opposite;
        let mut likely = own;
        likely.extend(opposite);
        likely.sort_unstable();
        likely.dedup();
        Choice { all, likely }
    });
    choices.collect()
}

/// A project's tests, and what is known of them.
struct Project<'t> {
    tests: &'t Tests,
    cases: Vec<Case>,
    /// The file the worker has them from.
    file: PathBuf,
    seconds: Vec<f64>,
    turns: Vec<i64>,
    groups: Vec<Vec<usize>>,
    /// How each mutant is tried, by its number.
    choices: Vec<Choice>,
    /// The tests that prove nothing: they fail without a mutant.
    known: Vec<String>,
    /// The first test of each name, and of each class and method.
    named: HashMap<String, usize>,
    /// What each test's time is measured by: longer than it took at first
    /// where a busy machine turned out to need it.
    usual: Mutex<Vec<f64>>,
    /// The tests cannot be set up twice in one process.
    alone: AtomicBool,
    /// Which test found a mutant, by its file and line.
    killers: Mutex<HashMap<String, Vec<(u32, usize)>>>,
}

/// The longest that all tests may take without a mutant.
const RECORDING: Duration = Duration::from_secs(3600);
/// How long the worker takes for what runs no test.
const READY: Duration = Duration::from_secs(120);

/// The seconds that a test has which took `usual` without a mutant, as the
/// worker gives them.
fn limit(usual: f64) -> f64 {
    3.0 + (5.0 * usual).min(5.0 + 2.0 * usual)
}

fn whole(method: &Case) -> String {
    format!("{}.{}", method.r#type, method.method)
}

impl<'t> Project<'t> {
    fn recorded(pass: &Pass, tests: &'t Tests) -> Result<Self, String> {
        let record = |opposite: bool| -> Result<(Recorded, PathBuf), String> {
            let order = if opposite { "opposite" } else { "own" };
            let file = pass.work.join(format!("{}.{order}.json", tests.assembly));
            let work = json!({ "do": "record", "to": file, "opposite": opposite });
            let mut worker = pass.worker(tests)?;
            match worker.ask(&work, RECORDING, &|| pass.stopped()) {
                Said::Answer(_) => {}
                Said::Hangs(_) => return Err("they do not end".into()),
                Said::Ended(why) => return Err(format!("their process ended: {why}")),
                Said::Stopped => return Err("the pass was stopped".into()),
            }
            // fault-site: csharp-strong.recorded
            let recorded = fs::read(&file).map_err(failed(&file))?;
            let recorded = serde_json::from_slice(&recorded);
            recorded
                .map(|recorded| (recorded, file.clone()))
                .map_err(|error| format!("{}: {error}", file.display()))
        };
        let (own, file) = record(false)?;
        let (opposite, _) = record(true)?;
        if own.cases.len() != opposite.cases.len() {
            return Err("there are other tests each time they are listed".into());
        }
        let mut named = HashMap::new();
        for (index, case) in own.cases.iter().enumerate() {
            named.entry(case.name.clone()).or_insert(index);
            named.entry(whole(case)).or_insert(index);
        }
        let own_tests = pass.plan.tests.iter().filter(|test| !test.runnable);
        let own_tests = own_tests.map(PlanTest::split);
        let own_tests = own_tests.filter(|(package, _)| *package == tests.assembly);
        let own_tests = own_tests.map(|(_, name)| unnumbered(name).to_owned());
        let known = own.failed.iter().cloned().chain(own_tests);
        let known = known.collect::<BTreeSet<_>>();
        Ok(Self {
            tests,
            choices: choices(&own, &opposite, pass.plan.mutants.len()),
            known: known.into_iter().collect(),
            named,
            file,
            usual: Mutex::new(own.seconds.clone()),
            seconds: own.seconds,
            turns: own.turns,
            groups: own.groups.into_iter().map(|(tests, _)| tests).collect(),
            cases: own.cases,
            alone: AtomicBool::new(false),
            killers: Mutex::default(),
        })
    }

    /// The test of the worker's that the plan's `name` is.
    fn case(&self, name: &str) -> Option<usize> {
        let name = unnumbered(name);
        let method = || name.split(['(', ' ']).next().unwrap_or_default();
        let found = self.named.get(name);
        found.or_else(|| self.named.get(method())).copied()
    }

    /// Whether a test of the plan can find a mutant here.
    fn proves(&self, name: &str) -> bool {
        let case = self.case(name);
        case.is_some_and(|case| !self.known.contains(&self.cases[case].name))
    }

    /// Says which tests passed in the run and fail here: they find nothing.
    fn say_failing(&self, pass: &Pass, diagnostics: &mut dyn Write) {
        let own = pass.plan.tests.iter().filter(|test| test.runnable);
        let own = own.map(PlanTest::split);
        let own = own.filter(|(package, _)| *package == self.tests.assembly);
        let own = own
            .map(|(_, name)| unnumbered(name))
            .collect::<HashSet<_>>();
        let failing = self.known.iter().filter(|name| own.contains(name.as_str()));
        let failing = failing.collect::<Vec<_>>();
        if let [first, ..] = failing[..] {
            let _ = writeln!(
                diagnostics,
                "[supercov] {}: {} test(s) that passed in the run fail in this pass without a mutant, and find none, such as {first}",
                self.tests.assembly,
                failing.len()
            );
        }
    }

    /// The tests for a mutant in the order they are tried in, and where those
    /// are cut that run together: first the ones that found a mutant close
    /// by, then those that reached it, those that share something with them,
    /// and every other, each time the quickest first.
    fn order(&self, number: usize, mutant: &PlanMutant) -> (Vec<usize>, Vec<usize>) {
        let choice = &self.choices[number];
        let line = mutant.line();
        let mut near = held(&self.killers)
            .get(&mutant.file)
            .cloned()
            .unwrap_or_default();
        near.sort_by_key(|(at, test)| (at.abs_diff(line), *test));
        near.truncate(12);
        let is_chosen = |test: &usize| choice.all || choice.likely.binary_search(test).is_ok();
        let mut taken = vec![false; self.cases.len()];
        let mut order = Vec::new();
        for (_, test) in near {
            if order.len() < 3 && is_chosen(&test) && !std::mem::replace(&mut taken[test], true) {
                order.push(test);
            }
        }
        let mut cuts = Vec::new();
        let mut add = |tests: &mut dyn Iterator<Item = usize>, order: &mut Vec<usize>| {
            let from = order.len();
            order.extend(tests.filter(|test| !std::mem::replace(&mut taken[*test], true)));
            let seconds = |test: &usize| self.seconds[*test];
            order[from..].sort_by(|a, b| seconds(a).total_cmp(&seconds(b)));
            cuts.push(order.len());
        };
        add(&mut choice.likely.iter().copied(), &mut order);
        if choice.all {
            let shares = |group: &&Vec<usize>| {
                let mut tests = group.iter();
                tests.any(|test| choice.likely.binary_search(test).is_ok())
            };
            let groups = self.groups.iter().filter(shares);
            add(&mut groups.flatten().copied(), &mut order);
            add(&mut (0..self.cases.len()), &mut order);
        }
        cuts.dedup();
        cuts.retain(|cut| 0 < *cut && *cut < order.len());
        (order, cuts)
    }

    /// A process that is ready for mutants, and what each test's time was
    /// measured by as it started. `single` where it is for one mutant.
    fn ready(&self, pass: &Pass, single: bool) -> Result<Running, String> {
        let given = held(&self.usual).clone();
        let mut worker = pass.worker(self.tests)?;
        let work = json!({ "do": "ready", "cases": self.file, "seconds": given, "single": single });
        match worker.ask(&work, READY, &|| pass.stopped()) {
            Said::Answer(ready) => {
                self.alone.fetch_or(!ready.twice, Ordering::Relaxed);
                Ok(Running {
                    worker,
                    given,
                    is_used: false,
                    processor: 0.0,
                })
            }
            Said::Hangs(_) => Err("their process does not start in time".into()),
            Said::Ended(why) => Err(format!("their process ended: {why}")),
            Said::Stopped => Err("the pass was stopped".into()),
        }
    }

    /// A test ran out of time. Whether it takes that long without the mutant
    /// too, here and now, which its limit was then too short for.
    fn is_slower(&self, pass: &Pass, name: Option<&str>, given: &[f64]) -> bool {
        let Some(case) = name.and_then(|name| self.case(name)) else {
            return false;
        };
        if held(&self.usual)[case] <= given[case] {
            let work = json!({
                "do": "run", "mutant": 0, "cases": [case], "cuts": [], "turns": i64::MAX,
                "known": [], "fresh": true, "single": true, "brief": false,
            });
            let started = Instant::now();
            let ran = self.ready(pass, true).map(|mut running| {
                let started = Instant::now();
                running.worker.ask(&work, READY, &|| pass.stopped());
                started.elapsed()
            });
            let took = ran.unwrap_or_else(|_| started.elapsed()).as_secs_f64();
            let mut usual = held(&self.usual);
            if limit(took) > 1.5 * limit(given[case]) {
                usual[case] = usual[case].max(took);
            }
        }
        held(&self.usual)[case] > given[case]
    }
}

/// A process that mutants are tried in.
struct Running {
    worker: Worker,
    given: Vec<f64>,
    is_used: bool,
    /// Seconds of processor time it said it took.
    processor: f64,
}

/// What a project's tests say of a mutant.
#[derive(Debug, PartialEq)]
enum Found {
    Killed(Option<String>, Option<String>),
    Timeout(String),
    Survived,
    Error(String),
}

/// How often a mutant is tried again where a try says nothing.
const TRIES: usize = 8;
/// The bytes a process may have and still be used for another mutant.
const LARGE: u64 = 1_500_000_000;

impl Project<'_> {
    /// Tries the mutant with `number`: what its tests say, and how many ran.
    /// None where the pass is over.
    fn try_one(
        &self,
        pass: &Pass,
        number: usize,
        place: &mut Option<Running>,
        load: &Mutex<Load>,
    ) -> Option<(Found, u64)> {
        let mutant = &pass.plan.mutants[number - 1];
        let choice = &self.choices[number];
        let (order, cuts) = self.order(number, mutant);
        let turns = order.iter().map(|test| self.turns[*test]).max();
        let turns = turns.unwrap_or_default().saturating_mul(100);
        let seconds = order.iter().map(|test| self.seconds[*test]).sum::<f64>();
        // The worker limits each test; this is for what hangs outside them.
        let limit = Duration::from_secs_f64(12.0 * seconds + 60.0);
        let mut known = self.known.iter().cloned().collect::<BTreeSet<_>>();
        let mut fresh = choice.all;
        let mut separate = false;
        let alone = |separate: bool| separate || self.alone.load(Ordering::Relaxed);
        let mut unsure = String::new();
        for _ in 0..TRIES {
            let is_alone = alone(separate);
            // One of its own is for a mutant that needs the code anew where
            // that cannot be had twice in a process.
            if is_alone && fresh {
                *place = None;
            }
            let mut running = match place.take() {
                Some(running) => running,
                None => match self.ready(pass, is_alone && fresh) {
                    Ok(running) => running,
                    Err(_) if pass.stopped() => return None,
                    Err(why) => return Some((Found::Error(why), 0)),
                },
            };
            // It is known from the first process on, which cannot be the one.
            if !is_alone && fresh && self.alone.load(Ordering::Relaxed) {
                continue;
            }
            let is_alone = alone(separate);
            let work = json!({
                "do": "run", "mutant": number, "cases": order, "cuts": cuts,
                "turns": turns.saturating_add(1_000_000), "known": known, "fresh": fresh, "single": is_alone, "brief": running.is_used,
            });
            let pid = running.worker.pid();
            held(load).busy.insert(pid, running.processor);
            let said = running.worker.ask(&work, limit, &|| pass.stopped());
            running.processor = held(load).finish(pid, &said);
            let answer = match said {
                Said::Stopped => return None,
                Said::Answer(answer) => answer,
                // What an earlier mutant left behind can hang or end a
                // process too: a new one decides.
                Said::Hangs(_) | Said::Ended(_) if running.is_used => {
                    fresh = true;
                    continue;
                }
                Said::Hangs(test) => {
                    if self.is_slower(pass, test.as_deref(), &running.given) {
                        continue;
                    }
                    let what = test.unwrap_or_else(|| "what runs outside the tests".into());
                    let why = format!("{what} did not end in time");
                    return Some((Found::Timeout(why), 1));
                }
                Said::Ended(why) => {
                    let why = format!("the process of its tests ended: {why}");
                    return Some((Found::Killed(None, Some(why)), 1));
                }
            };
            // Service discovery can see types from other copies of the
            // application in this process. Even a repeat with a new copy
            // can then fail to resolve a service that is registered.
            let private = is_alone && fresh;
            let dependency_failure = answer
                .why
                .as_deref()
                .is_some_and(|why| why.contains("Microsoft.Extensions.DependencyInjection."));
            if !private && dependency_failure {
                separate = true;
                fresh = true;
                continue;
            }
            // An earlier edit can leave the process unable to run even the
            // original tests. Check again before ruling out a test.
            if running.is_used && answer.sure == "no" {
                fresh = true;
                continue;
            }
            running.is_used = true;
            if !private && answer.memory < LARGE {
                *place = Some(running);
            }
            if answer.undecided {
                fresh = true;
                continue;
            }
            if answer.sure == "no" {
                // Even two edits that require every test can run them in
                // different orders. Keep these exclusions local to this edit.
                unsure = answer.killer.unwrap_or_default();
                known.insert(unsure.clone());
                known.extend(answer.failing);
                continue;
            }
            return Some(self.found(mutant, *answer));
        }
        let why = format!("its tests fail with it and without it, {unsure} the last of them");
        Some((Found::Error(why), 0))
    }

    fn found(&self, mutant: &PlanMutant, answer: Answer) -> (Found, u64) {
        let ran = answer.ran;
        if answer.spent {
            let why = answer.killer.unwrap_or_else(|| "a test".into());
            let why =
                format!("a loop turned over 100 times more than in any test without it, in {why}");
            return (Found::Timeout(why), ran);
        }
        if let Some(killer) = answer.killer {
            let case = self.named.get(&killer);
            let case = case.or_else(|| self.named.get(&answer.method.unwrap_or_default()));
            if let Some(case) = case {
                let mut killers = held(&self.killers);
                let killers = killers.entry(mutant.file.clone()).or_default();
                killers.push((mutant.line(), *case));
            }
            return (Found::Killed(Some(killer), answer.why), ran);
        }
        match answer.error {
            Some(why) => (Found::Killed(None, Some(why)), ran),
            None => (Found::Survived, ran),
        }
    }

    /// The plan's test that `name` is, for the verdict.
    fn planned(&self, pass: &Pass, name: &str) -> String {
        let own = format!("{}::{name}", self.tests.assembly);
        let method = own.split(['(', ' ']).next().unwrap_or_default();
        let is_it = |test: &&PlanTest| test.id == own;
        let is_near = |test: &&PlanTest| {
            let rest = test.id.strip_prefix(method);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['(', ' ']))
        };
        let tests = &pass.plan.tests;
        let found = tests.iter().find(is_it);
        let found = found.or_else(|| tests.iter().find(is_near));
        found.map_or(own.clone(), |test| test.id.clone())
    }
}

// ---- the mutants, one after another

/// A mutant that waits for the tests of one more project.
struct Job {
    number: usize,
    project: usize,
    /// The projects after that one, the next one last.
    left: Vec<usize>,
    tests: u64,
    spent: Duration,
}

/// The mutants that wait, by the project they wait for.
struct Queue(Mutex<Vec<VecDeque<Job>>>);

impl Queue {
    /// Every mutant that some test reaches. The others are judged here.
    fn of(
        pass: &Pass,
        switched: &Switched,
        projects: &[Project],
        lost: &[(String, String)],
    ) -> Self {
        let queue = Self(Mutex::new(
            projects.iter().map(|_| VecDeque::new()).collect(),
        ));
        let count = pass.plan.mutants.len();
        let mut numbers = (1..=count).collect::<Vec<_>>();
        // Neighbours are not tried at once: what finds the one is tried
        // first for the other.
        numbers.sort_by_key(|number| (*number as u32).wrapping_mul(2_654_435_761));
        let is_reached = |number: &usize| projects.iter().any(|it| !it.choices[*number].is_none());
        let evaluated = numbers.iter().copied().filter(is_reached);
        let evaluated = evaluated.map(|number| &*pass.plan.mutants[number - 1].file);
        let evaluated = evaluated.collect::<HashSet<_>>();
        for number in numbers {
            let mutant = &pass.plan.mutants[number - 1];
            let of = projects.iter().enumerate();
            let of = of.filter(|(_, project)| !project.choices[number].is_none());
            let mut left = of.map(|(index, _)| index).rev().collect::<Vec<_>>();
            let first = left.pop();
            if let Some(project) = first.filter(|_| switched.placed.contains(&number)) {
                queue.add(Job {
                    number,
                    project,
                    left,
                    tests: 0,
                    spent: Duration::ZERO,
                });
                continue;
            }
            let judged = unreached(pass, number, switched, projects, lost, &evaluated);
            pass.record(mutant, &judged);
        }
        queue
    }

    fn add(&self, job: Job) {
        held(&self.0)[job.project].push_back(job);
    }

    /// The next mutant, of `project` while it has any: its process is there.
    fn take(&self, project: Option<usize>) -> Option<Job> {
        let mut waiting = held(&self.0);
        let own = project.and_then(|project| waiting[project].pop_front());
        own.or_else(|| {
            let longest = waiting.iter_mut().max_by_key(|waiting| waiting.len());
            longest.and_then(VecDeque::pop_front)
        })
    }

    fn waiting(&self) -> usize {
        held(&self.0).iter().map(VecDeque::len).sum()
    }

    fn run(&self, pass: &Pass, projects: &[Project]) {
        let load = Mutex::new(Load::default());
        let work = || {
            let mut place = None;
            let mut last = None;
            while !pass.stopped()
                && let Some(mut job) = self.take(last)
            {
                let index = job.project;
                if last != Some(index) {
                    place = None;
                    last = Some(index);
                }
                let started = Instant::now();
                let project = &projects[index];
                let Some((found, ran)) = project.try_one(pass, job.number, &mut place, &load)
                else {
                    return;
                };
                job.tests += ran;
                job.spent += started.elapsed();
                if found == Found::Survived
                    && let Some(next) = job.left.pop()
                {
                    job.project = next;
                    self.add(job);
                    continue;
                }
                let judged = Verdict {
                    tests: job.tests,
                    duration_ms: job.spent.as_millis() as u64,
                    ..match found {
                        Found::Survived => verdict("survived", None),
                        Found::Timeout(why) => verdict("timeout", why),
                        Found::Error(why) => verdict("error", why),
                        Found::Killed(killer, why) => Verdict {
                            killed_by: killer.map(|name| project.planned(pass, &name)),
                            ..verdict("killed", why)
                        },
                    }
                };
                pass.record(&pass.plan.mutants[job.number - 1], &judged);
            }
        };
        let first = workers().min(self.waiting());
        let is_asked = std::env::var_os("SUPERCOV_STRONG_WORKERS").is_some();
        let most = most_processes(first, is_asked);
        std::thread::scope(|scope| {
            let start = || crate::threads::spawn_scoped(scope, work);
            let mut running = (0..first).map(|_| start()).collect::<Vec<_>>();
            let mut seen = Instant::now();
            let mut idle = 0;
            while running.iter().any(|worker| !worker.is_finished()) {
                std::thread::sleep(Duration::from_millis(50));
                if !should_measure(is_asked, seen.elapsed()) {
                    continue;
                }
                // Tests that wait for a timer leave the machine idle: there
                // is one more process for as long as they do.
                let cores = held(&load).take() / seen.elapsed().as_secs_f64();
                seen = Instant::now();
                idle = idle_looks(idle, cores, first);
                running.retain(|worker| !worker.is_finished());
                if is_one_more(idle, running.len(), most, self.waiting()) {
                    running.push(start());
                    idle = 1;
                }
            }
            for worker in running {
                worker.join().unwrap_or_else(crate::threads::rethrow);
            }
        });
    }
}

/// How often it is looked at whether the machine is idle.
const LOOK: Duration = Duration::from_secs(2);

/// With a fixed worker count, a reading cannot change the schedule.
fn should_measure(is_asked: bool, elapsed: Duration) -> bool {
    !is_asked && elapsed >= LOOK
}

/// How many processes there are at most, of `first` to begin with: no other
/// where somebody asked for a number.
fn most_processes(first: usize, is_asked: bool) -> usize {
    if is_asked { first } else { 3 * first }
}

/// For how many looks on end the machine was idle, with `cores` at work now.
fn idle_looks(before: u32, cores: f64, first: usize) -> u32 {
    if cores + 1.2 < first as f64 {
        before + 1
    } else {
        0
    }
}

/// Whether one more process has a mutant to try, and the machine room for it.
fn is_one_more(idle: u32, running: usize, most: usize, waiting: usize) -> bool {
    idle >= 2 && running < most && waiting > running
}

/// Seconds of processor time that the tests took since it was last asked.
#[derive(Default)]
struct Load {
    finished: f64,
    /// Processor seconds already counted for each process still trying a mutant.
    busy: HashMap<u32, f64>,
}

impl Load {
    fn finish(&mut self, pid: u32, said: &Said) -> f64 {
        let counted = self.busy.remove(&pid).unwrap();
        let Said::Answer(answer) = said else {
            return counted;
        };
        let used = answer.processor.max(counted);
        self.finished += used - counted;
        used
    }

    fn take(&mut self) -> f64 {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        // A whole suite can take longer than two looks. Counting only
        // replies would have a busy machine start still more processes.
        let pids = self
            .busy
            .keys()
            .copied()
            .map(Pid::from_u32)
            .collect::<Vec<_>>();
        let mut system = System::new();
        let kind = ProcessRefreshKind::nothing().with_cpu().without_tasks();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), false, kind);
        self.elapsed(|pid| {
            let process = system.process(Pid::from_u32(pid))?;
            Some(process.accumulated_cpu_time() as f64 / 1000.0)
        })
    }

    fn elapsed(&mut self, read: impl Fn(u32) -> Option<f64>) -> f64 {
        let mut seconds = std::mem::take(&mut self.finished);
        for (&pid, counted) in &mut self.busy {
            let used = read(pid).unwrap_or_default().max(*counted);
            seconds += used - *counted;
            *counted = used;
        }
        seconds
    }
}

/// The verdict on a mutant that no test reaches.
fn unreached(
    pass: &Pass,
    number: usize,
    switched: &Switched,
    projects: &[Project],
    lost: &[(String, String)],
    evaluated: &HashSet<&str>,
) -> Verdict {
    if !switched.placed.contains(&number) {
        if let Some(why) = switched.refused.get(&number) {
            return verdict("unviable", why.clone());
        }
        let why = switched.broken.get(&number);
        let why = why.map(|why| format!("its project does not compile with its mutants: {why}"));
        return verdict(
            "error",
            why.unwrap_or_else(|| {
                "the code its tests ran on does not have it: measure the run again".into()
            }),
        );
    }
    let mutant = &pass.plan.mutants[number - 1];
    let tests = mutant.candidates.iter();
    let tests = tests.filter_map(|candidate| pass.plan.tests.get(candidate.test));
    let tests = tests.map(PlanTest::split).collect::<Vec<_>>();
    let of = |package: &str| projects.iter().find(|it| it.tests.assembly == package);
    let proves = |(package, name): &(&str, &str)| of(package).is_some_and(|it| it.proves(name));
    if tests.is_empty() || tests.iter().any(proves) {
        // The run saw all of a file run and this pass none of it: it ran in
        // a program of its own.
        if !evaluated.contains(&*mutant.file) {
            let why = "no test evaluates anything in its file here: mutants are not tried in a program that tests start";
            return verdict("error", why.to_owned());
        }
        // Its code is in a line that they run, and is not evaluated there.
        return verdict("survived", "no test evaluates it".to_owned());
    }
    let why = lost
        .iter()
        .find(|(name, _)| tests.iter().any(|(package, _)| package == name));
    let why = why.map(|(name, why)| format!("the tests of {name} do not run with mutants: {why}"));
    verdict(
        "error",
        why.unwrap_or_else(|| "its tests fail in this pass without it too".into()),
    )
}

#[cfg(all(test, unix))]
mod stand_in;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_worker_counts_even_before_its_first_reply() {
        let mut load = Load {
            finished: 0.5,
            busy: HashMap::from([(1, 0.0), (2, 1.0)]),
        };
        assert_eq!(load.elapsed(|_| Some(1.5)), 2.5);
        assert_eq!(load.elapsed(|pid| (pid == 1).then_some(1.0)), 0.0);
        assert_eq!(load.elapsed(|_| Some(2.0)), 1.0);
        let reply = Said::Answer(serde_json::from_value(json!({"processor": 2.25})).unwrap());
        assert_eq!(load.finish(1, &reply), 2.25);
        load.busy.insert(1, 2.5);
        assert_eq!(load.finish(1, &reply), 2.5);
        assert_eq!(load.finish(2, &Said::Stopped), 2.0);
        assert!(load.busy.is_empty());
        assert_eq!(load.elapsed(|_| None), 0.25);
        assert_eq!(load.elapsed(|_| Some(2.0)), 0.0);
    }

    #[test]
    fn a_process_gone_before_the_next_look_keeps_its_last_reading() {
        let missing = i32::MAX as u32;
        let mut load = Load::default();
        load.busy.insert(missing, 1.5);
        assert_eq!(load.take(), 0.0);
        assert_eq!(load.finish(missing, &Said::Stopped), 1.5);
    }

    #[test]
    fn a_running_process_can_be_measured_between_replies() {
        let pid = std::process::id();
        let mut load = Load::default();
        load.busy.insert(pid, 0.0);
        let sample = load.take();
        assert_eq!(load.busy[&pid], sample);
        // A reply rounded down by the worker cannot undo a reading.
        let reply = Said::Answer(serde_json::from_value(json!({"processor": 0.0})).unwrap());
        assert_eq!(load.finish(pid, &reply), sample);
        assert_eq!(load.elapsed(|_| None), 0.0);
    }

    #[test]
    fn an_idle_machine_has_more_processes() {
        assert!(!should_measure(true, LOOK));
        assert!(!should_measure(false, Duration::ZERO));
        assert!(should_measure(false, LOOK));
        assert_eq!([true, false].map(|asked| most_processes(4, asked)), [4, 12]);
        assert_eq!([2.0, 3.5].map(|cores| idle_looks(1, cores, 4)), [2, 0]);
        for (idle, running, most, waiting, expected) in [
            (2, 4, 12, 5, true),
            (1, 4, 12, 5, false),
            (2, 12, 12, 20, false),
            (2, 4, 12, 4, false),
        ] {
            assert_eq!(is_one_more(idle, running, most, waiting), expected);
        }
    }

    fn mutant(id: &str) -> PlanMutant {
        PlanMutant {
            id: id.into(),
            file: "src/a.cs".into(),
            decided: None,
            candidates: Vec::new(),
        }
    }

    #[test]
    fn a_mutant_is_found_by_its_id() {
        let whole = mutant("src/a.cs:7:16-8:21:StringLiteral:a:b");
        let expected = ([7, 16, 8, 21], "StringLiteral", "a:b");
        assert_eq!(whole.place(), Some(expected));
        assert_eq!(whole.line(), 7);
        for id in [
            "src/b.cs:7:16-7:21:A:b",
            "src/a.cs",
            "src/a.cs:7:16",
            "src/a.cs:7:16:7:21:A:b",
            "src/a.cs:7:x-7:21:A:b",
            "src/a.cs:7",
            "src/a.cs:7:16-7",
            "src/a.cs:7:16-7:21",
            "src/a.cs:7:16-7:21:A",
        ] {
            assert_eq!((mutant(id).place(), mutant(id).line()), (None, 0), "{id}");
        }
    }

    #[test]
    fn a_test_s_number_is_not_its_name() {
        for (name, expected) in [
            ("Tests.One", "Tests.One"),
            ("Tests.One [2]", "Tests.One"),
            ("Tests.One(a: [2])", "Tests.One(a: [2])"),
            ("Tests.One [b]", "Tests.One [b]"),
            ("Tests.One[2]", "Tests.One[2]"),
        ] {
            assert_eq!(unnumbered(name), expected);
        }
    }

    #[test]
    fn frameworks_are_told_apart_by_their_version() {
        for (framework, expected) in [
            ("net8.0", Some((8, 0))),
            ("net10.0-windows10.0.19041", Some((10, 0))),
            ("netcoreapp3.1", Some((3, 1))),
            ("net48", None),
            ("netstandard2.0", None),
            ("uap10.0", None),
            ("net8.x", None),
        ] {
            assert_eq!(version(framework), expected, "{framework}");
        }
    }

    /// What one run of three tests recorded: what each reached, what was
    /// reached for the first two of them, and for all.
    fn recorded(reach: [&[usize]; 3], group: &[usize], outside: &[usize]) -> Recorded {
        Recorded {
            cases: Vec::new(),
            seconds: vec![0.0; 3],
            turns: vec![0; 3],
            reach: reach.map(<[usize]>::to_vec).to_vec(),
            groups: vec![(vec![0, 1], group.to_vec())],
            outside: outside.to_vec(),
            failed: Vec::new(),
        }
    }

    #[test]
    fn code_that_runs_once_has_every_test_tried() {
        let own = recorded([&[1, 2], &[2], &[]], &[3], &[5]);
        // The second test came first, and ran what the first one had.
        let opposite = recorded([&[2], &[1, 2], &[]], &[3], &[]);
        let choice = |all: bool, likely: &[usize]| Choice {
            all,
            likely: likely.to_vec(),
        };
        let expected = [
            choice(false, &[]),
            choice(true, &[0, 1]),
            choice(false, &[0, 1]),
            choice(false, &[0, 1]),
            choice(false, &[]),
            choice(true, &[]),
        ];
        let choices = choices(&own, &opposite, 5);
        assert_eq!(choices, expected);
        let none = choices.iter().map(Choice::is_none).collect::<Vec<_>>();
        assert_eq!(none, [true, false, false, false, true, false]);
    }
}
