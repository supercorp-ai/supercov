//! Which of a Swift package's mutants its tests notice.
//!
//! The package was built once with every mutant in it (`crate::swift_build`).
//! Its tests first run as the user's command has them run, with no mutant on,
//! which says what each test reaches and how long it takes. Then every mutant
//! gets test processes of its own, with it switched on from their start, that
//! run only the tests that reach it and stop at the first failure.
//!
//! One failure is no proof where tests share a file or a port with those that
//! run beside them, or fail now and then. So the test that failed has to fail
//! again, the same tests have to pass where no mutant is on, and where it does
//! not fail by itself, or has also failed without a mutant, the failure has to
//! come back five times.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, mpsc};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::child_signal_guard::{
    ChildSignalGuard, kill_group, kill_tree, process_group, register_group, status,
};
use crate::fault_fs as fs;
use crate::fault_process::Launch as _;
#[cfg(unix)]
use crate::process_supervision::value_in;
use crate::strong_driver::{PHASE, STOPPED_AT};
use crate::strong_plan::{Candidate, CandidateReason, Verdict};
use crate::swift_build::{Built, Package};
use crate::swift_evidence::{Recorded, XCTEST, read_swift_evidence};
use crate::swift_map::Text;
use crate::swift_mutants::candidate;
use crate::swift_tools::{MUTANT_VARIABLE, Toolchain, found};

/// The number that no mutant has: a process gets it that is to run without
/// one, and leaves no evidence behind.
pub(crate) const NONE: u32 = u32::MAX;

/// What a set of tests may take beside a multiple of what it took.
const SPARE: Duration = Duration::from_secs(10);

/// How many tests one process is asked for by name.
const TOGETHER: usize = 1000;

/// How often a failure has to come back that has also come without a mutant.
const TIMES: usize = 5;

/// How many times the tests of a mutant are run with it and without it, where
/// they fail now and then, and how many of those have to fail for it to count.
const TRIED: usize = 10;
const OFTEN: usize = TIMES - 2;

/// How often a test process is looked at.
const LOOK: Duration = Duration::from_millis(5);

/// How long what a process wrote may take to arrive once it has ended.
const LEFT: Duration = Duration::from_secs(2);

/// The verdicts, as they are reached.
pub(crate) struct Results {
    path: PathBuf,
    file: Mutex<std::fs::File>,
}

impl Results {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        // fault-site: swift-judge.results
        let file = fs::open_with(&options, path);
        let file = file.map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            file: Mutex::new(file),
        })
    }

    /// Whether the pass was told to stop: what that cut short says nothing.
    pub(crate) fn stopped(&self) -> bool {
        self.path.with_file_name(STOPPED_AT).exists()
    }

    fn record(&self, id: &str, verdict: &Verdict) {
        let mut line = serde_json::to_value(verdict).expect("plain data serializes");
        line["id"] = id.into();
        self.line(&line);
    }

    fn line(&self, line: &Value) {
        if self.stopped() {
            return;
        }
        let mut file = self.file.lock().expect("no thread panics with it");
        // One that cannot be written is one without a verdict.
        let _ = fs::write_all(&mut file, format!("{line}\n").as_bytes());
    }

    /// How each mutant fared so far, by its id.
    fn known(&self) -> BTreeMap<String, String> {
        let lines = fs::read_to_string(&self.path).unwrap_or_default();
        let lines = lines
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok());
        lines
            .filter_map(|line| line["id"].as_str().zip(line["status"].as_str()).map(owned))
            .collect()
    }

    /// Gives `verdict` to every mutant of the plan that has none.
    pub(crate) fn record_rest(&self, plan: &Path, verdict: &Verdict) -> Result<(), String> {
        let known = self.known();
        let plan = Plan::read(plan)?;
        let rest = plan.mutants.iter();
        rest.filter(|mutant| !known.contains_key(&mutant.id))
            .for_each(|mutant| self.record(&mutant.id, verdict));
        Ok(())
    }
}

/// A verdict that no test gave.
pub(crate) fn verdict(status: &str, reason: Option<String>) -> Verdict {
    Verdict {
        status: status.into(),
        killed_by: None,
        tests: 0,
        duration_ms: 0,
        reason,
    }
}

/// What the pass is to do, as every driver is told.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    tests: Vec<PlanTest>,
    mutants: Vec<PlanMutant>,
    timeout_factor: f64,
}

fn owned((one, other): (&str, &str)) -> (String, String) {
    (one.to_owned(), other.to_owned())
}

#[derive(Deserialize)]
struct PlanTest {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct PlanMutant {
    id: String,
    file: String,
    candidates: Vec<Candidate>,
}

/// Files in the driver's share of the plan. A package can contain many
/// more, especially when the command selected a file or a diff.
pub(crate) fn planned_files(path: &Path) -> Result<BTreeSet<String>, String> {
    // fault-site: swift-strong.plan
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let plan = serde_json::from_slice::<Plan>(&bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(plan.mutants.into_iter().map(|mutant| mutant.file).collect())
}

impl Plan {
    fn read(path: &Path) -> Result<Self, String> {
        // fault-site: swift-judge.plan
        let plan = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_slice(&plan).map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// A test that passed without a mutant.
pub(crate) struct Test {
    pub(crate) name: String,
    id: String,
    pub(crate) is_xctest: bool,
    milliseconds: u64,
    place: Option<(String, usize)>,
}

/// A mutant to be judged.
pub(crate) struct Judged<'a> {
    id: &'a str,
    pub(crate) number: u32,
    /// The tests that reach it, by their place in [`Trial::tests`].
    pub(crate) tests: Vec<usize>,
    /// Whether code that ran for no test reached it too.
    outside: bool,
    guarded: bool,
}

/// What starts some tests, and how many it starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Start {
    pub(crate) program: PathBuf,
    pub(crate) arguments: Vec<OsString>,
    pub(crate) tests: Vec<usize>,
}

/// How a test process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    Passed,
    /// With the line that says so, and the test of XCTest that was running.
    Failed(String, Option<String>),
    /// It ended well, without having run all that it was asked for.
    Short,
    /// The limit reached and, when reported, the last case XCTest started.
    Late(String, Option<String>),
}

/// What a mutant's tests say of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Said {
    Survived,
    Killed {
        line: String,
        by: Option<usize>,
    },
    Late(String),
    /// They fail or end early with no mutant on too, and others passed.
    Unclear,
}

/// A bundle of tests, by the name of its module.
#[derive(Debug, PartialEq, Eq)]
struct Bundle {
    name: String,
    path: PathBuf,
}

pub(crate) struct Trial<'a> {
    pub(crate) built: &'a Built,
    /// The user's own `swift test`.
    arguments: &'a [OsString],
    pub(crate) results: &'a Results,
    directory: PathBuf,
    pub(crate) environment: Vec<(OsString, OsString)>,
    bundles: Vec<Bundle>,
    pub(crate) tests: Vec<Test>,
    pub(crate) factor: f64,
    /// How long all tests took, and whether they passed.
    whole: Duration,
    sound: bool,
    pub(crate) memory: u64,
    shared: u64,
    room: RwLock<()>,
    /// Whether each set of tests passes by itself.
    proved: Mutex<HashMap<Start, Arc<OnceLock<bool>>>>,
    /// What fails now and then with no mutant on, by the line that says so.
    noise: Mutex<BTreeSet<String>>,
    /// Two of the user's commands at once would wait for each other.
    pub(crate) turn: Mutex<()>,
    pub(crate) starts: AtomicUsize,
    /// What each bundle of an Xcode project ran in.
    #[cfg(target_os = "macos")]
    pub(crate) hosts: Vec<crate::xcode_judge::Host>,
    /// Whether something else ran code of the project too.
    #[cfg(target_os = "macos")]
    pub(crate) has_others: bool,
}

/// Runs the user's `swift test` on what was `built`, and then every mutant of
/// the plan beside `results`. Returns what the command itself exits with.
pub(crate) fn judge(built: Built, results: &Path, arguments: &[OsString]) -> i32 {
    let _guard = ChildSignalGuard::install();
    let phase = results.with_file_name(PHASE);
    let judged = run(built, results, arguments, &phase);
    let _ = fs::remove_file(&phase);
    judged.unwrap_or_else(|why| {
        eprintln!("[supercov] the mutants of this package are not judged: {why}");
        1
    })
}

fn run(
    mut built: Built,
    results: &Path,
    arguments: &[OsString],
    phase: &Path,
) -> Result<i32, String> {
    let plan = Plan::read(&results.with_file_name("plan.json"))?;
    let results = Results::open(results)?;
    let _ = fs::write(phase, "running the tests without a mutant");
    let started = Instant::now();
    let mut command = command_of(&built, arguments);
    command.current_dir(&built.from);
    let ended = status(&mut command).map_err(|error| format!("the tests: {error}"))?;
    let whole = started.elapsed();
    let packages = [(built.place.clone(), std::mem::take(&mut built.package))];
    let recorded = read_swift_evidence(&built.copy, &packages, &[0])?;
    let [(_, package)] = packages;
    built.package = package;
    let _ = fs::remove_file(phase);

    let known = results.known();
    let open = plan.mutants.iter().filter(|mutant| {
        // One command may test the same code more than once.
        !matches!(
            known.get(&mutant.id).map(String::as_str),
            Some("killed" | "timeout" | "unviable")
        )
    });
    let open = open.map(|mutant| (mutant.id.as_str(), mutant));
    let open = open.collect::<BTreeMap<_, _>>();
    let (tests, places) = tests_of(&recorded, &plan);
    let mut judged = Vec::new();
    let mut found_in_build = BTreeSet::new();
    let files = built.package.files.iter();
    let mut files = files.filter(|(_, source)| !source.mutants.is_empty());
    files.try_for_each(|(file, source)| {
        let path = built.place.join("authored").join(file);
        // fault-site: swift-judge.authored
        let text = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let text = Text::new(&text);
        let mutants = source.mutants.iter().zip(source.base..);
        let mutants = mutants.filter_map(|(mutant, number)| {
            let id = candidate(file, &text, mutant).id;
            let (id, planned) = open.get_key_value(id.as_str())?;
            Some((*id, planned, mutant, number))
        });
        judged.extend(mutants.filter_map(|(id, planned, mutant, number)| {
            found_in_build.insert(id);
            if !mutant.placed {
                results.record(id, &not_placed(&built.package, file, mutant));
                return None;
            }
            let reached = (source.base + mutant.by) as usize;
            // A cancellation can take another path the second time. Keep
            // both the tests that ran the code during coverage and those
            // that reached its switch here. Only the latter can vouch for
            // candidates added because the first run had no attribution.
            let mut ran = tests
                .iter()
                .map(|test| recorded.tests[&test.name].probes.contains(&reached))
                .collect::<Vec<_>>();
            let chosen = select(&planned.candidates, &places, &mut ran);
            let outside = recorded.outside.contains(&reached);
            if chosen.is_empty() && !outside {
                if !known.contains_key(id) {
                    let why = "no test reached it when the tests ran for this pass";
                    results.record(id, &verdict("survived", Some(why.into())));
                }
                return None;
            }
            Some(Judged {
                id,
                number,
                tests: chosen,
                outside,
                guarded: mutant.guarded,
            })
        }));
        Ok::<_, String>(())
    })?;
    // Those of another package are not in this build.
    let here = open.iter();
    let here = here.filter(|(_, mutant)| built.package.files.contains_key(&mutant.file));
    here.filter(|(id, _)| !found_in_build.contains(*id))
        .for_each(|(id, _)| {
            let why = "its file has changed since the run: measure it again";
            results.record(id, &verdict("error", Some(why.into())));
        });
    let environment = environment_of_tests(&built.toolchain);
    let (workers, usual, limit) = workers(whole);
    let trial = Trial {
        bundles: bundles_of(&built),
        directory: built.from.join(&built.launch.package),
        environment,
        arguments,
        results: &results,
        tests,
        factor: plan.timeout_factor,
        whole,
        sound: ended.success(),
        memory: memory_of_one(usual),
        shared: memory_of_one(limit),
        room: RwLock::new(()),
        proved: Mutex::default(),
        noise: Mutex::default(),
        turn: Mutex::default(),
        starts: AtomicUsize::new(0),
        #[cfg(target_os = "macos")]
        has_others: crate::xcode_judge::has_others(&built.place),
        #[cfg(target_os = "macos")]
        hosts: crate::xcode_judge::settled(&built, crate::xcode_judge::hosts_of(&built.place)),
        built: &built,
    };
    let judging = Instant::now();
    let doubts = trial.judge_all(&judged, workers, limit);
    results.line(&json!({
        "summary": true,
        "driver": "swift",
        "mutants": judged.len(),
        "workers": workers,
        "workerLimit": limit,
        "baselineMs": whole.as_millis() as u64,
        "mutantsMs": judging.elapsed().as_millis() as u64,
        "processes": trial.starts.load(Ordering::Relaxed),
        "doubts": doubts,
    }));
    Ok(ended.code().unwrap_or(1))
}

fn command_of(built: &Built, arguments: &[OsString]) -> Command {
    let program = "swift";
    #[cfg(target_os = "macos")]
    let program = built
        .launch
        .project
        .as_ref()
        .map_or(program, |_| "xcodebuild");
    let environment = &built.toolchain.environment;
    let mut command = Command::new(found(environment, program));
    let environment = environment.iter();
    command
        .args(arguments)
        .env_clear()
        .envs(environment.map(|(name, value)| (name, value)));
    command
}

/// Why a mutant is not in the build.
fn not_placed(package: &Package, file: &str, mutant: &crate::swift_build::Mutant) -> Verdict {
    match package.said_of(file, mutant) {
        Some(said) => verdict("unviable", Some(format!("the compiler refused it: {said}"))),
        None => verdict(
            "error",
            Some("the compiler takes no choice between two versions of this code".into()),
        ),
    }
}

/// Keep the plan's order, then any additional tests from this pass.
fn select(
    candidates: &[Candidate],
    places: &HashMap<usize, usize>,
    ran: &mut [bool],
) -> Vec<usize> {
    let mut chosen = Vec::new();
    for candidate in candidates {
        let Some(&test) = places.get(&candidate.test) else {
            continue;
        };
        let direct = matches!(
            candidate.reason,
            CandidateReason::Infected | CandidateReason::Unknown
        );
        if ran[test] || direct {
            chosen.push(test);
            ran[test] = false;
        }
    }
    chosen.extend(
        ran.iter()
            .enumerate()
            .filter_map(|(i, hit)| hit.then_some(i)),
    );
    chosen
}

/// The tests that passed, each with the plan's number of it.
fn tests_of(recorded: &Recorded, plan: &Plan) -> (Vec<Test>, HashMap<usize, usize>) {
    let (mut tests, mut places) = (Vec::new(), HashMap::new());
    let ran = plan.tests.iter().enumerate();
    let ran =
        ran.filter_map(|(number, test)| Some((number, test, recorded.tests.get(&test.name)?)));
    ran.filter(|(.., record)| record.status == "passed")
        .for_each(|(number, test, record)| {
            places.insert(number, tests.len());
            tests.push(Test {
                name: test.name.clone(),
                id: test.id.clone(),
                is_xctest: record.runner == XCTEST,
                milliseconds: record.milliseconds.unwrap_or_default(),
                place: record.place.clone(),
            });
        });
    (tests, places)
}

/// Small Linux runners often have two test processes waiting for their
/// timeouts at once. Give the other mutants a turn on the remaining cores.
/// On larger machines a test process can keep several processors busy.
fn default_workers(processors: usize, linux: bool) -> (usize, usize) {
    let half = (processors / 2).max(1);
    if linux && processors >= 4 {
        (half.max(4), half)
    } else {
        (half, half)
    }
}

/// The normal concurrency, the divisor for an isolated retry's memory
/// budget, and the maximum including slow tests. Keep explicit limits and
/// small machines on the original schedule.
fn schedule(
    processors: usize,
    linux: bool,
    asked: Option<usize>,
    room: bool,
) -> (usize, usize, usize) {
    if let Some(count) = asked {
        let count = count.min(processors);
        return (count, count, count);
    }
    let (workers, usual) = default_workers(processors, linux);
    let limit = if linux && (4..8).contains(&processors) && room {
        8
    } else {
        workers
    };
    (workers, usual, limit)
}

/// A long suite can keep the machine busy with useful work even after
/// several seconds. Share a turn only when the entire control run took
/// less than half the spare time allowed for a single mutant. A container
/// can have much less memory than sysconf reports for the machine.
fn can_share(whole: Duration, per_worker: u64, read: impl Fn(&str) -> Option<String>) -> bool {
    whole < SPARE / 2
        && per_worker > 1 << 30
        && [
            "/sys/fs/cgroup/memory.max",
            "/sys/fs/cgroup/memory/memory.limit_in_bytes",
        ]
        .iter()
        .filter_map(|path| read(path))
        .filter_map(|text| text.trim().parse::<u64>().ok())
        .all(|bytes| bytes / 9 >= per_worker)
}

fn workers(whole: Duration) -> (usize, usize, usize) {
    let asked = std::env::var("SUPERCOV_STRONG_WORKERS").ok();
    let asked = asked
        .and_then(|asked| asked.parse::<usize>().ok())
        .filter(|n| *n > 0);
    let processors = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    schedule(
        processors,
        cfg!(target_os = "linux"),
        asked,
        can_share(whole, memory_of_one(8), |path| {
            fs::read_to_string(path).ok()
        }),
    )
}

/// On a four-core runner a few hung tests can occupy all the workers for
/// two complete timeouts. Allow one more mutant per slow one, up to the
/// thread limit. A test keeps its original deadline and confirmation runs.
#[derive(Default)]
struct Starts {
    recent: Mutex<Vec<(u32, Instant)>>,
    finished: Condvar,
}

struct Running<'a>(&'a Starts, u32);

impl Starts {
    fn start(&self, number: u32, workers: usize, slow: Duration) -> Running<'_> {
        let mut recent = self.recent.lock().expect("no thread panics");
        while recent.len() >= workers {
            let Some(left) = slow.checked_sub(recent[0].1.elapsed()) else {
                recent.remove(0);
                continue;
            };
            recent = self
                .finished
                .wait_timeout(recent, left)
                .expect("no thread panics")
                .0;
        }
        recent.push((number, Instant::now()));
        Running(self, number)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut recent = self.0.recent.lock().expect("no thread panics");
        recent.retain(|(n, _)| *n != self.1);
        self.0.finished.notify_one();
    }
}

/// How much memory one test process may take before it is taken for one that
/// does not end: its part of the machine's, and no less than one gigabyte.
#[cfg(unix)]
fn memory_of_one(workers: usize) -> u64 {
    // SAFETY: `sysconf` reads no memory of this program's.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let whole = u64::try_from(pages).unwrap_or_default() * u64::try_from(size).unwrap_or_default();
    (whole / (workers as u64 + 1)).max(1 << 30)
}

/// Swift is not measured where this is not known.
#[cfg(not(unix))]
fn memory_of_one(_workers: usize) -> u64 {
    u64::MAX
}

/// How much memory a process has, where the system says it.
#[cfg(target_os = "macos")]
fn memory_of(pid: u32) -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    // SAFETY: the call fills a structure of the version that it is told.
    let failed = unsafe {
        libc::proc_pid_rusage(
            pid.cast_signed(),
            libc::RUSAGE_INFO_V0,
            usage.as_mut_ptr().cast(),
        )
    };
    // SAFETY: it is filled, and was all zeros before.
    (failed == 0).then(|| unsafe { usage.assume_init() }.ri_phys_footprint)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn memory_of(pid: u32) -> Option<u64> {
    let said = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages = said.split(' ').nth(1).map(str::parse::<u64>);
    // SAFETY: `sysconf` reads no memory of this program's.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let size = u64::try_from(size).unwrap_or_default();
    pages.and_then(Result::ok).map(|pages| pages * size)
}

#[cfg(not(unix))]
fn memory_of(_pid: u32) -> Option<u64> {
    None
}

/// The environment that `swift test` gives the tests it starts, as far as they
/// need it, without what costs time when a test crashes.
fn environment_of_tests(toolchain: &Toolchain) -> Vec<(OsString, OsString)> {
    let mut environment = toolchain.environment.clone();
    environment.push(("SWIFT_BACKTRACE".into(), "enable=no".into()));
    // A build with `--enable-code-coverage` writes a file for each process.
    environment.push(("LLVM_PROFILE_FILE".into(), "/dev/null".into()));
    #[cfg(target_os = "macos")]
    {
        let platform = developer(toolchain).join("Platforms/MacOSX.platform/Developer");
        // Xcode 26 has a part of XCTest among the private ones.
        let mut frameworks = platform.join("Library/Frameworks").into_os_string();
        frameworks.push(":");
        frameworks.push(platform.join("Library/PrivateFrameworks"));
        environment.push(("DYLD_FRAMEWORK_PATH".into(), frameworks));
        environment.push(("DYLD_LIBRARY_PATH".into(), platform.join("usr/lib").into()));
    }
    environment
}

/// Where Xcode keeps its programs.
#[cfg(target_os = "macos")]
fn developer(toolchain: &Toolchain) -> PathBuf {
    let said = toolchain.run("xcode-select", &["-p"], None);
    let said = said.map(|said| String::from_utf8_lossy(&said.stdout).trim().to_owned());
    said.unwrap_or_default().into()
}

/// The bundles of tests that the build made.
fn bundles_of(built: &Built) -> Vec<Bundle> {
    let mut words = vec!["build", "--show-bin-path"];
    words.extend(built.launch.options.iter().map(String::as_str));
    let said = built.toolchain.run("swift", &words, Some(&built.from));
    let said = said.map(|said| String::from_utf8_lossy(&said.stdout).trim().to_owned());
    // Without any, only the user's own command can run the tests.
    // fault-site: swift-judge.bundles
    let entries = said.ok().and_then(|place| fs::read_dir(place).ok());
    let mut bundles = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| bundle_at(&entry.path()))
        .collect::<Vec<_>>();
    bundles.sort_by(|one, other| one.name.cmp(&other.name));
    bundles
}

/// A Mac has a directory for each; elsewhere it is a program.
fn bundle_at(path: &Path) -> Option<Bundle> {
    let name = path.file_name().and_then(OsStr::to_str);
    let name = name.and_then(|name| {
        #[cfg(target_os = "macos")]
        return name.strip_suffix(".xctest");
        #[cfg(not(target_os = "macos"))]
        name.strip_suffix("-test-runner")
            .or_else(|| name.strip_suffix(".xctest"))
            .filter(|_| path.is_file())
    });
    name.map(|name| Bundle {
        name: name.to_owned(),
        path: path.to_owned(),
    })
}

/// What a program of tests is told to run those of XCTest: nothing where it
/// has no others in it.
#[cfg(not(target_os = "macos"))]
fn for_xctest(program: &Path) -> Vec<OsString> {
    if program.extension() == Some(OsStr::new("xctest")) {
        Vec::new()
    } else {
        words(&["--testing-library", "xctest"])
    }
}

fn words(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// `text` with nothing in it that a pattern reads as anything but itself.
fn escaped(text: &str) -> String {
    let letters = text.chars().map(|letter| match letter {
        '_' | '`' | '/' => letter.to_string(),
        _ if letter.is_ascii_punctuation() => format!("\\{letter}"),
        _ => letter.to_string(),
    });
    letters.collect()
}

/// Swift Testing compiles each filter and tries it against the tests in the
/// bundle. Share the start of nearby names in small groups. Keep the opening
/// parenthesis in each alternative so e.g. run() cannot select runMore().
fn swift_filters<'a>(names: impl Iterator<Item = &'a str>) -> Vec<OsString> {
    let names = names
        .map(|name| name.split('(').next().unwrap_or_default())
        .collect::<Vec<_>>();
    let mut args = Vec::new();
    for group in names.chunks(8) {
        // Avoid splitting a grapheme or combining very long names into one
        // command-line argument.
        if group.len() == 1 || group.iter().any(|n| !n.is_ascii() || n.len() > 4096) {
            args.extend(
                group
                    .iter()
                    .flat_map(|name| ["--filter".into(), format!("^{}\\(", escaped(name)).into()]),
            );
            continue;
        }
        let prefix = group[1..].iter().fold(group[0], |prefix, name| {
            let len = prefix
                .bytes()
                .zip(name.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            &prefix[..len]
        });
        let choices = group
            .iter()
            .map(|name| format!("{}\\(", escaped(&name[prefix.len()..])))
            .collect::<Vec<_>>()
            .join("|");
        args.extend([
            "--filter".into(),
            format!("^{}(?:{choices})", escaped(prefix)).into(),
        ]);
    }
    args
}

/// How long some tests may take.
pub(crate) fn limit(factor: f64, took: Duration) -> Duration {
    SPARE + took.mul_f64(factor.max(1.0))
}

/// A failure in a mixed selection counts on its own only if that test
/// consistently fails with the edit and passes without it. A timeout,
/// missing bundle or incomplete run does not establish either result.
fn apart(noticed: &[Said], mut ask: impl FnMut(usize, bool) -> Ended) -> Said {
    let mut tried = BTreeSet::new();
    for answer in noticed {
        let Said::Killed { by: Some(test), .. } = *answer else {
            continue;
        };
        if !tried.insert(test) {
            continue;
        }
        let fails = (0..TIMES).all(|_| matches!(ask(test, true), Ended::Failed(..)));
        if fails && (0..TRIED).all(|_| matches!(ask(test, false), Ended::Passed)) {
            return answer.clone();
        }
    }
    Said::Survived
}

/// A failure hidden by other cases must recur in a fresh process every
/// time with the change, and never without it. A timeout is inconclusive.
fn isolated_failure(mut run: impl FnMut(bool) -> Ended) -> Option<String> {
    let Ended::Failed(line, _) = run(true) else {
        return None;
    };
    let repeats = (1..TIMES).all(|_| matches!(run(true), Ended::Failed(..)));
    (repeats && (0..TRIED).all(|_| run(false) == Ended::Passed)).then_some(line)
}

const SHORT_MS: u64 = 50;

/// Only the first isolated attempt per case after a group timeout. A failure
/// still needs all its repeats and controls at their usual deadlines.
const QUICK_CHECK: Duration = Duration::from_secs(1);

/// Only wait for a case to start if the group reported case names.
/// A runner that buffers its output still gets a short process limit.
#[derive(Clone, Copy)]
enum QuickCheck {
    FromLaunch,
    FromCase,
}

fn first_check(running: Option<&str>) -> QuickCheck {
    if running.is_some() {
        QuickCheck::FromCase
    } else {
        QuickCheck::FromLaunch
    }
}

fn deadlines(ordinary: Duration, quick: Option<QuickCheck>) -> (Duration, Option<Duration>) {
    match quick {
        None => (ordinary, None),
        Some(QuickCheck::FromLaunch) => (ordinary.min(QUICK_CHECK), None),
        Some(QuickCheck::FromCase) => (ordinary, Some(QUICK_CHECK)),
    }
}

/// A short first group is worth its process only where a long selection
/// follows it. Keep the plan's order within the group. Charge a millisecond
/// even to tests that finished within a tick of the clock.
fn first_group(tests: &[usize], milliseconds: impl Fn(usize) -> u64) -> Vec<usize> {
    let mut budget = SHORT_MS;
    let mut short = Vec::new();
    let mut left = 0u64;
    for &test in tests {
        let cost = milliseconds(test).max(1);
        if cost <= budget {
            short.push(test);
            budget -= cost;
        } else {
            left = left.saturating_add(cost);
        }
    }
    if left < 500 {
        short.clear();
    }
    short
}

/// Try at most two cases in a package, each with a short deadline.
/// With just two, a slow measurement of the other case must not hide
/// its assertion. Start with the one XCTest wasn't running when it
/// stopped. A name changes only the order, never the verdict.
fn quick_cases(
    number: u32,
    group: &[usize],
    tests: &[Test],
    package: bool,
    running: Option<&str>,
) -> Vec<usize> {
    // A passing control must never become a retry of the changed code.
    if number == NONE || group.len() < 2 || !tests[group[0]].is_xctest {
        return Vec::new();
    }
    let milliseconds = |i: usize| tests[i].milliseconds;
    // A short group can stall on the same case as the full selection.
    // A package can still check its quickest cases in separate processes.
    if !package && !first_group(group, milliseconds).is_empty() {
        return Vec::new();
    }
    let pair = package && group.len() == 2;
    let mut quick = group
        .iter()
        .copied()
        .filter(|&test| pair || milliseconds(test) <= SHORT_MS)
        .collect::<Vec<_>>();
    quick.sort_by_key(|&test| milliseconds(test));
    quick.truncate(if package { 2 } else { 1 });
    if quick.len() == 2 && running.is_some_and(|name| tests[quick[0]].name.ends_with(name)) {
        quick.swap(0, 1);
    }
    quick
}

/// A short group can establish a kill, never a survival. A missing
/// bundle, an unnamed failure or a failed control leaves the full
/// selection to decide.
fn confirmed_failure(
    group: &[usize],
    launch: impl Fn(&[usize]) -> Option<Start>,
    changed: impl Fn(&Start) -> Ended,
    identify: impl Fn(&str, Option<&str>, &[usize]) -> Option<usize>,
    passes: impl Fn(&Start) -> bool,
) -> Option<Said> {
    let start = launch(group)?;
    let Ended::Failed(line, running) = changed(&start) else {
        return None;
    };
    let by = identify(&line, running.as_deref(), &start.tests)?;
    let test = launch(&[by])?;
    (passes(&start) && passes(&test) && matches!(changed(&test), Ended::Failed(..)))
        .then_some(Said::Killed { line, by: Some(by) })
}

/// Why a selection needs another turn after the other workers finish.
enum Retry {
    Unconfirmed(String),
    PassedTogether,
}

/// Swift Testing runs tests in the same process concurrently. One pass
/// under load can miss a timing-dependent failure. An isolated retry can
/// reveal one, but only repeated failures with clean controls count.
fn replay_pass(tried: Said, compare: impl FnOnce() -> Said) -> Said {
    match tried {
        Said::Killed { .. } => compare(),
        _ => Said::Survived,
    }
}

/// A selection can pass while the full command runs out of time under
/// load. Require two timeouts or two failures. A split needs one more
/// attempt, and a passing command always settles it.
fn whole_result(mut run: impl FnMut() -> Ended) -> Said {
    let mut failed = false;
    let mut late = false;
    loop {
        match run() {
            Ended::Passed | Ended::Short => return Said::Survived,
            Ended::Late(why, _) if late => return Said::Late(why),
            Ended::Late(..) => late = true,
            Ended::Failed(..) if failed => {
                return Said::Killed {
                    line: String::new(),
                    by: None,
                };
            }
            Ended::Failed(..) => failed = true,
        }
    }
}

/// A timeout cannot confirm an assertion failure, or vice versa. Stop
/// when one result has recurred often enough or neither can still do so.
fn retried(
    each_time: bool,
    mut run: impl FnMut(bool) -> Said,
    separate: impl FnOnce(&[Said]) -> Said,
) -> Said {
    let mut failures = Vec::new();
    let mut late = 0;
    let mut other = None;
    for left in (0..TRIED).rev() {
        let answer = run(true);
        match answer {
            Said::Killed { .. } => failures.push(answer.clone()),
            Said::Late(_) => late += 1,
            _ => other = Some(answer.clone()),
        }
        let most = failures.len().max(late);
        if most == OFTEN {
            let always_failed = each_time && late == 0 && other.is_none();
            if always_failed || (0..TRIED).all(|_| run(false) == Said::Survived) {
                return answer;
            }
            break;
        }
        if most + left < OFTEN {
            break;
        }
    }
    other.unwrap_or_else(|| separate(&failures))
}

impl Trial<'_> {
    /// Judges every mutant, and says how many verdicts were in doubt.
    fn judge_all(&self, judged: &[Judged], workers: usize, limit: usize) -> usize {
        #[cfg(target_os = "macos")]
        let judged = self.many_at_once(judged, workers);
        #[cfg(target_os = "macos")]
        let judged = judged.as_slice();
        let alone = Mutex::new(Vec::new());
        let killed = Mutex::new(Vec::new());
        let starts = Starts::default();
        crate::threads::parallel_map_with(judged, limit, |mutant| {
            let _running = starts.start(mutant.number, workers, Duration::from_secs(2));
            if self.results.stopped() {
                return;
            }
            let started = Instant::now();
            let early = self.short_failure(mutant);
            let confirmed = early.is_some();
            let said = early.unwrap_or_else(|| self.tried(mutant));
            let Said::Killed { line, by } = &said else {
                let retry = match said {
                    Said::Late(_) if self.held_up(mutant, 2) => {
                        Some(Retry::Unconfirmed(String::new()))
                    }
                    Said::Survived if self.ran_together(mutant) => Some(Retry::PassedTogether),
                    _ => None,
                };
                if let Some(retry) = retry {
                    alone
                        .lock()
                        .expect("no thread panics")
                        .push((mutant, retry));
                } else {
                    self.record(mutant, &said, started);
                }
                return;
            };
            if confirmed || self.again(mutant, *by) {
                self.record(mutant, &said, started);
                killed
                    .lock()
                    .expect("no thread panics")
                    .push((mutant, line.clone()));
            } else {
                alone
                    .lock()
                    .expect("no thread panics")
                    .push((mutant, Retry::Unconfirmed(line.clone())));
            }
        });
        let alone = alone.into_inner().expect("no thread panics");
        let mut doubts = alone.len();
        for (mutant, retry) in alone {
            let started = Instant::now();
            let mut said = self.tried(mutant);
            let Retry::Unconfirmed(line) = retry else {
                said = replay_pass(said, || self.compared(mutant, false));
                self.record(mutant, &said, started);
                continue;
            };
            // Late with nothing beside it, and late without the mutant too.
            if matches!(said, Said::Late(_)) && self.held_up(mutant, 1) {
                said = Said::Survived;
            }
            let compares = match &said {
                Said::Killed { by, .. } => !self.again(mutant, *by),
                said => *said == Said::Survived && !line.is_empty(),
            };
            if compares {
                // One that names no test, as a crash does not, cannot be asked
                // again by itself, but failed both times.
                let failed_twice =
                    !line.is_empty() && matches!(said, Said::Killed { by: None, .. });
                said = self.compared(mutant, failed_twice);
            }
            if !line.is_empty() && !matches!(said, Said::Killed { .. }) {
                self.noise
                    .lock()
                    .expect("no thread panics")
                    .insert(shape(&line));
            }
            self.record(mutant, &said, started);
            if matches!(said, Said::Killed { .. }) {
                killed
                    .lock()
                    .expect("no thread panics")
                    .push((mutant, line));
            }
        }
        // A failure that comes without a mutant too can come twice by chance.
        for (mutant, line) in killed.into_inner().expect("no thread panics") {
            if !self
                .noise
                .lock()
                .expect("no thread panics")
                .contains(&shape(&line))
            {
                continue;
            }
            doubts += 1;
            let started = Instant::now();
            self.record(mutant, &self.compared(mutant, true), started);
        }
        doubts
    }

    /// Reversing a guard can expose invalid input. In XCTest a previous
    /// case can hide the failure by changing the state of the process.
    /// Keep the full selection and check its passing groups case by case.
    fn check_guard(&self, mutant: &Judged) -> Option<Said> {
        self.starts_of(&mutant.tests, false)
            .into_iter()
            .filter(|start| start.tests.len() > 1 && self.tests[start.tests[0]].is_xctest)
            .flat_map(|start| start.tests)
            .find_map(|test| self.check_case(mutant, test, None))
    }

    fn check_case(&self, mutant: &Judged, test: usize, first: Option<QuickCheck>) -> Option<Said> {
        self.starts_of(&[test], false)
            .into_iter()
            .find_map(|start| {
                let mut deadline = first;
                let line = isolated_failure(|changed| {
                    let number = if changed { mutant.number } else { NONE };
                    self.one_with_limit(&start, number, deadline.take())
                })?;
                Some(Said::Killed {
                    line,
                    by: Some(test),
                })
            })
    }

    fn ran_together(&self, mutant: &Judged) -> bool {
        // A change reached outside tests already had the whole command.
        !mutant.outside
            && self
                .starts_of(&mutant.tests, false)
                .iter()
                .any(|start| start.tests.len() > 1 && !self.tests[start.tests[0]].is_xctest)
    }

    /// XCTest decides the order of the test names it is given. Ask the
    /// cheap tests first when otherwise they would wait behind long ones.
    /// Only a named failure, reproduced on its own with both unmutated
    /// controls passing, can end the search. Everything else, even a
    /// timeout, goes to the ordinary full selection.
    fn short_failure(&self, mutant: &Judged) -> Option<Said> {
        if mutant.tests.len() < 2 || !mutant.tests.iter().all(|i| self.tests[*i].is_xctest) {
            return None;
        }
        let short = first_group(&mutant.tests, |i| self.tests[i].milliseconds);
        if short.is_empty() {
            return None;
        }
        confirmed_failure(
            &short,
            |tests| self.starts_of(tests, false).into_iter().next(),
            |start| self.one(start, mutant.number),
            |line, running, tests| self.culprit(line, running, tests),
            |start| self.passes(start),
        )
    }

    /// Whether the tests of a mutant that is late take that `part` of their
    /// limit without it too, or more: the machine is held up then, and says
    /// nothing of the mutant.
    fn held_up(&self, mutant: &Judged, part: u32) -> bool {
        let starts = self.starts_of(&mutant.tests, false);
        starts.iter().any(|start| {
            let started = Instant::now();
            self.one(start, NONE);
            started.elapsed() > limit(self.factor, self.took(&start.tests)) / part
        })
    }

    /// What is said of a mutant whose tests may have failed by chance. What
    /// they do can hang on chance with it, as the order of a set does, and it
    /// is what makes them fail then: so they are to fail several times with it
    /// and never without it, unless they failed `each_time` and still do.
    fn compared(&self, mutant: &Judged, each_time: bool) -> Said {
        let without = Judged {
            id: mutant.id,
            number: NONE,
            tests: mutant.tests.clone(),
            outside: mutant.outside,
            guarded: false,
        };
        retried(
            each_time,
            |changed| self.tried(if changed { mutant } else { &without }),
            |failures| {
                // A different test can fail without the change. Check
                // the named cases alone before dismissing the group.
                if mutant.tests.len() < 2 {
                    return Said::Survived;
                }
                apart(failures, |test, changed| {
                    let starts = self.starts_of(&[test], false);
                    starts.first().map_or(Ended::Short, |start| {
                        self.one(start, if changed { mutant.number } else { NONE })
                    })
                })
            },
        )
    }

    pub(crate) fn record(&self, mutant: &Judged, said: &Said, started: Instant) {
        // A selection can pass on a retry after an unrelated failure.
        // Check the final survival whichever path produced it.
        let isolated = if mutant.guarded && *said == Said::Survived {
            self.check_guard(mutant)
        } else {
            None
        };
        let (status, by, reason) = match isolated.as_ref().unwrap_or(said) {
            Said::Survived => ("survived", None, None),
            Said::Killed { by, .. } => ("killed", *by, None),
            Said::Late(why) => ("timeout", None, Some(why.clone())),
            Said::Unclear => {
                let why = "the tests that reach it fail without a mutant too when they run by themselves, and so does the command";
                ("error", None, Some(why.to_owned()))
            }
        };
        let verdict = Verdict {
            status: status.into(),
            killed_by: by.map(|test| self.tests[test].id.clone()),
            tests: mutant.tests.len() as u64,
            duration_ms: started.elapsed().as_millis() as u64,
            reason,
        };
        self.results.record(mutant.id, &verdict);
    }

    /// What the tests that reach `mutant` say of it.
    fn tried(&self, mutant: &Judged) -> Said {
        let mut said = Said::Survived;
        if !mutant.tests.is_empty() {
            said = self.asked(mutant, false);
            if said == Said::Unclear {
                // Tests that share something across suites can fail in a
                // selection that never runs like that: suite by suite then.
                said = self.asked(mutant, true);
            }
        }
        // Where something outside of every test reached it as well, such as a
        // program that a test started, only all of the command can tell.
        match said {
            Said::Survived if !mutant.outside => said,
            Said::Survived | Said::Unclear => self.everything(mutant.number),
            said => said,
        }
    }

    fn asked(&self, mutant: &Judged, by_suite: bool) -> Said {
        let starts = self.starts_of(&mutant.tests, by_suite);
        // One whose bundle is nowhere to be found cannot be started by itself.
        let started = starts.iter().map(|start| start.tests.len()).sum::<usize>();
        let mut unclear = started < mutant.tests.len();
        for start in starts {
            let mut ended = self.one(&start, mutant.number);
            if let Ended::Late(_, running) = &ended {
                // A hanging case can hide an assertion later in XCTest's
                // order. Try to prove that failure before waiting again.
                // Only a confirmed kill with a clean group control can
                // replace the second full attempt.
                let quick = quick_cases(
                    mutant.number,
                    &start.tests,
                    &self.tests,
                    !self.built.package.is_project,
                    running.as_deref(),
                );
                let first = first_check(running.as_deref());
                let kill = quick
                    .into_iter()
                    .find_map(|test| self.check_case(mutant, test, Some(first)));
                if let Some(kill) = kill.filter(|_| self.passes(&start)) {
                    return kill;
                }
                ended = self.one(&start, mutant.number);
            }
            match ended {
                Ended::Passed => {}
                Ended::Short => unclear = true,
                _ if !self.passes(&start) => unclear = true,
                Ended::Late(why, _) => return Said::Late(why),
                Ended::Failed(line, running) => {
                    let by = self.culprit(&line, running.as_deref(), &start.tests);
                    return Said::Killed { line, by };
                }
            }
        }
        if unclear {
            Said::Unclear
        } else {
            Said::Survived
        }
    }

    /// How tests end with a mutant, late only where they are so twice: a
    /// machine that is busy with something else can hold them up once.
    #[cfg(target_os = "macos")]
    pub(crate) fn twice_late(&self, start: &Start, mutant: u32) -> Ended {
        match self.one(start, mutant) {
            Ended::Late(..) => self.one(start, mutant),
            ended => ended,
        }
    }

    /// Whether the same tests pass with no mutant on, asked once and only
    /// after they failed with one.
    pub(crate) fn passes(&self, start: &Start) -> bool {
        let answer = {
            let mut proved = self.proved.lock().expect("no thread panics");
            proved.entry(start.clone()).or_default().clone()
        };
        *answer.get_or_init(|| match self.one(start, NONE) {
            Ended::Passed => true,
            Ended::Failed(line, _) => {
                self.noise
                    .lock()
                    .expect("no thread panics")
                    .insert(shape(&line));
                false
            }
            _ => false,
        })
    }

    /// Only another failure confirms a named kill. A timeout on the
    /// isolated retry leaves the full selection to decide.
    fn again(&self, mutant: &Judged, by: Option<usize>) -> bool {
        by.is_some_and(|test| {
            let starts = self.starts_of(&[test], false);
            let mut ended = starts.iter().map(|start| self.one(start, mutant.number));
            ended.any(|ended| matches!(ended, Ended::Failed(..)))
        })
    }

    /// What starts `tests`: a process for each library and bundle, or for each
    /// suite of theirs, those that took the least first.
    fn starts_of(&self, tests: &[usize], by_suite: bool) -> Vec<Start> {
        #[cfg(target_os = "macos")]
        if self.built.launch.project.is_some() {
            return self.hosted_starts(tests, by_suite);
        }
        let mut groups = BTreeMap::<_, Vec<usize>>::new();
        tests.iter().for_each(|test| {
            let one = &self.tests[*test];
            let suite = one
                .name
                .rsplit_once('/')
                .map_or(&*one.name, |(suite, _)| suite);
            let suite = if by_suite { suite } else { "" };
            let module = one.name.split('.').next().unwrap_or_default();
            groups
                .entry((module, one.is_xctest, suite))
                .or_default()
                .push(*test);
        });
        let mut groups = groups.into_iter().collect::<Vec<_>>();
        groups.sort_by_key(|(_, tests)| self.took(tests));
        let starts = groups.iter().flat_map(|((module, is_xctest, _), tests)| {
            let bundle = self.bundle_of(module);
            bundle.into_iter().flat_map(move |bundle| {
                let parts = tests.chunks(TOGETHER);
                parts.map(move |tests| self.start(bundle, *is_xctest, tests))
            })
        });
        starts.collect()
    }

    /// The bundle that a module's tests are in: its own, or the package's one.
    fn bundle_of(&self, module: &str) -> Option<&Bundle> {
        let is = |bundle: &&Bundle| {
            let letters = bundle.name.chars();
            let name = letters.map(|letter| {
                if letter.is_alphanumeric() {
                    letter
                } else {
                    '_'
                }
            });
            name.eq(module.chars())
        };
        match self.bundles.as_slice() {
            [only] => Some(only),
            bundles => bundles.iter().find(is),
        }
    }

    fn start(&self, bundle: &Bundle, is_xctest: bool, tests: &[usize]) -> Start {
        let names = tests.iter().map(|test| self.tests[*test].name.as_str());
        let (program, arguments) = if is_xctest {
            self.xctest(bundle, &names.collect::<Vec<_>>().join(","))
        } else {
            self.swift_testing(bundle, swift_filters(names).into_iter())
        };
        Start {
            program,
            arguments,
            tests: tests.to_vec(),
        }
    }

    /// What runs the tests of XCTest in `list`.
    #[cfg(not(target_os = "macos"))]
    fn xctest(&self, bundle: &Bundle, list: &str) -> (PathBuf, Vec<OsString>) {
        let mut arguments = for_xctest(&bundle.path);
        arguments.push(list.into());
        (bundle.path.clone(), arguments)
    }

    #[cfg(target_os = "macos")]
    fn xctest(&self, bundle: &Bundle, list: &str) -> (PathBuf, Vec<OsString>) {
        let agent = "Platforms/MacOSX.platform/Developer/Library/Xcode/Agents/xctest";
        let mut arguments = words(&["-XCTest", list]);
        arguments.push((&bundle.path).into());
        (self.developer().join(agent), arguments)
    }

    /// What runs the tests of Swift Testing that `filters` find.
    #[cfg(not(target_os = "macos"))]
    fn swift_testing(
        &self,
        bundle: &Bundle,
        filters: impl Iterator<Item = OsString>,
    ) -> (PathBuf, Vec<OsString>) {
        let mut arguments = words(&["--testing-library", "swift-testing"]);
        arguments.extend(filters);
        (bundle.path.clone(), arguments)
    }

    #[cfg(target_os = "macos")]
    fn swift_testing(
        &self,
        bundle: &Bundle,
        filters: impl Iterator<Item = OsString>,
    ) -> (PathBuf, Vec<OsString>) {
        let binary = bundle.path.join("Contents/MacOS").join(&bundle.name);
        let helper = "libexec/swift/pm/swiftpm-testing-helper";
        // `usr/lib/swift/host` is where the toolchain's libraries are.
        let toolchain = self.built.toolchain.host.ancestors().nth(3);
        let mut arguments = words(&["--test-bundle-path"]);
        arguments.extend([binary.clone().into(), binary.into()]);
        arguments.extend(words(&["--testing-library", "swift-testing"]));
        arguments.extend(filters);
        (toolchain.unwrap_or(Path::new("/")).join(helper), arguments)
    }

    /// Xcode's directory, as the environment of the tests has it.
    #[cfg(target_os = "macos")]
    fn developer(&self) -> PathBuf {
        let mut frameworks = self.environment.iter().rev();
        let frameworks = frameworks.find(|(name, _)| name == "DYLD_LIBRARY_PATH");
        let platform = frameworks.map(|(_, place)| Path::new(place));
        let developer = platform.and_then(|place| place.ancestors().nth(5));
        developer.unwrap_or(Path::new("/")).to_owned()
    }

    /// How long `tests` took: no longer than the whole command, though each
    /// that ran beside others waited for them too.
    pub(crate) fn took(&self, tests: &[usize]) -> Duration {
        let took = tests.iter().map(|test| self.tests[*test].milliseconds);
        Duration::from_millis(took.sum()).min(self.whole)
    }

    /// Runs one test process with the mutant of that number on.
    fn one(&self, start: &Start, mutant: u32) -> Ended {
        self.one_with_limit(start, mutant, None)
    }

    fn one_with_limit(&self, start: &Start, mutant: u32, quick: Option<QuickCheck>) -> Ended {
        #[cfg(target_os = "macos")]
        if self.built.launch.project.is_some() {
            return self.one_hosted(start, mutant);
        }
        let (limit, case) = deadlines(limit(self.factor, self.took(&start.tests)), quick);
        let (ended, ran) = with_room(&self.room, self.shared, self.memory, |memory| {
            let mut command = Command::new(&start.program);
            command
                .args(&start.arguments)
                .current_dir(&self.directory)
                .env_clear()
                .envs(self.environment.iter().map(|(name, value)| (name, value)))
                .env(MUTANT_VARIABLE, mutant.to_string());
            self.starts.fetch_add(1, Ordering::Relaxed);
            observed(&mut command, limit, memory, true, case)
        });
        match ended {
            Ended::Passed if ran < start.tests.len() => Ended::Short,
            ended => ended,
        }
    }

    /// Runs the user's own command with the mutant of that number on.
    fn everything(&self, mutant: u32) -> Said {
        #[cfg(target_os = "macos")]
        if let Some(said) = self.all_hosted(mutant) {
            return said;
        }
        if !self.sound {
            return Said::Unclear;
        }
        let _turn = self.turn.lock().expect("no thread panics");
        whole_result(|| {
            let arguments = self.arguments;
            #[cfg(target_os = "macos")]
            let again = crate::xcode_judge::results_in(self.built);
            #[cfg(target_os = "macos")]
            let arguments = &crate::xcode_judge::once_more(arguments, &again);
            let mut command = command_of(self.built, arguments);
            #[cfg(target_os = "macos")]
            command.env(crate::xcode_judge::variable(), mutant.to_string());
            command
                .current_dir(&self.built.from)
                .env(MUTANT_VARIABLE, mutant.to_string());
            self.starts.fetch_add(1, Ordering::Relaxed);
            let limit = limit(self.factor, self.whole);
            watched(&mut command, limit, u64::MAX, false).0
        })
    }

    /// The test, of those that were started, that a line says has failed.
    pub(crate) fn culprit(
        &self,
        line: &str,
        running: Option<&str>,
        tests: &[usize],
    ) -> Option<usize> {
        if let [only] = tests {
            return Some(*only);
        }
        let named = |name: &str| {
            let mut tests = tests.iter().copied();
            tests.find(|test| self.tests[*test].name.ends_with(name))
        };
        if let Some(name) = running {
            return named(name);
        }
        // Where it failed is in the test itself more often than not: the last
        // of that file's that begins above it.
        let (file, at) = place_of(line)?;
        let begins = tests.iter().filter_map(|test| {
            let place = self.tests[*test].place.as_ref();
            place.map(|(of, begins)| (of, *begins, *test))
        });
        let begins = begins.filter(|(of, ..)| **of == file);
        let begins = begins.map(|(_, begins, test)| (begins, test));
        begins
            .filter(|(begins, _)| *begins <= at)
            .max()
            .map(|(_, test)| test)
    }
}

/// The file and the line of ` at PricesTests.swift:12:3`.
fn place_of(line: &str) -> Option<(String, usize)> {
    line.match_indices(" at ").find_map(|(at, mark)| {
        let (file, rest) = line[at + mark.len()..].split_once(':')?;
        let line = rest.split_once(':').map_or(rest, |(line, _)| line);
        let line = line.parse().ok()?;
        file.ends_with(".swift").then(|| (file.to_owned(), line))
    })
}

/// A line without what differs from one time to the next, such as times and
/// addresses, but with the place it names.
fn shape(line: &str) -> String {
    let mut shape = String::new();
    let mut before = ' ';
    let mut in_place = false;
    for letter in line.chars() {
        if letter.is_ascii_digit() {
            if !before.is_ascii_digit() {
                in_place = before == ':';
            }
            if in_place || before != '0' {
                shape.push(if in_place { letter } else { '0' });
            }
            before = if in_place { letter } else { '0' };
            continue;
        }
        shape.push(letter);
        before = letter;
    }
    shape
}

/// Whether a line says that a test failed.
fn says_failed(line: &str) -> bool {
    [": error: ", " recorded an issue ", "Fatal error"]
        .iter()
        .any(|mark| line.contains(mark))
        || line.contains(" failed after ") && line.contains("Test ")
}

/// `Class/test` of `Test Case '-[Module.Class test]' started.` on a Mac, or of
/// `Test Case 'Class.test' started at …`.
fn started_in(line: &str) -> Option<String> {
    let (name, rest) = line.split_once("Test Case '")?.1.split_once('\'')?;
    if !rest.starts_with(" started") {
        return None;
    }
    let name = name.trim_start_matches("-[").trim_end_matches(']');
    let (class, method) = name.rsplit_once([' ', '.'])?;
    let class = class.rsplit_once('.').map_or(class, |(_, class)| class);
    Some(format!(".{class}/{method}"))
}

/// How many tests a line says have run: `Executed 3 tests, with 0 failures`
/// or `Test run with 3 tests in 1 suite passed`.
fn ran_in(line: &str) -> Option<usize> {
    let rest = line
        .split_once("Executed ")
        .or_else(|| line.split_once("Test run with "))?
        .1;
    let (number, rest) = rest.split_once(' ')?;
    rest.starts_with("test").then(|| number.parse().ok())?
}

/// What a test process said of itself.
#[derive(Default)]
struct Heard {
    failure: Option<(String, Option<String>)>,
    /// The test of XCTest that it started last.
    running: Option<String>,
    ran: usize,
    /// What it wrote last.
    last: String,
}

/// A variable for one command and all that it starts.
#[cfg(unix)]
fn started_as() -> String {
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    let number = STARTED.fetch_add(1, Ordering::Relaxed);
    format!("SUPERCOV_SWIFT_STARTED_{}_{number}", std::process::id())
}

/// Starts `command`, and ends it at the first failure it reports, or once it
/// has taken too long or too much: how it ended, and how many tests it says it
/// ran. The user's own command runs to its end, which is what counts for it.
pub(crate) fn watched(
    command: &mut Command,
    limit: Duration,
    memory: u64,
    stops: bool,
) -> (Ended, usize) {
    observed(command, limit, memory, stops, None).unwrap_or_else(|| out_of_memory(memory))
}

fn out_of_memory(memory: u64) -> (Ended, usize) {
    (
        Ended::Late(format!("no end at {} MB of memory", memory >> 20), None),
        0,
    )
}

/// Extra workers share the same total memory. A test that reaches the smaller
/// share gets another start, alone and with the ordinary allowance, before
/// its answer counts. Time spent waiting here is outside the test's clock.
fn with_room(
    room: &RwLock<()>,
    shared: u64,
    ordinary: u64,
    mut run: impl FnMut(u64) -> Option<(Ended, usize)>,
) -> (Ended, usize) {
    if shared < ordinary {
        {
            let _together = room.read().expect("no thread panics");
            if let Some(answer) = run(shared) {
                return answer;
            }
        }
        let _alone = room.write().expect("no thread panics");
        return run(ordinary).unwrap_or_else(|| out_of_memory(ordinary));
    }
    run(ordinary).unwrap_or_else(|| out_of_memory(ordinary))
}

/// None means the process exceeded its share of memory.
fn observed(
    command: &mut Command,
    mut limit: Duration,
    memory: u64,
    stops: bool,
    mut case: Option<Duration>,
) -> Option<(Ended, usize)> {
    enum Notice {
        Failure,
        CaseDeadline(Duration),
    }

    let failed = |line: String| Some((Ended::Failed(line, None), 0));
    let pipe = std::io::pipe();
    let pipe = pipe.and_then(|(read, write)| write.try_clone().map(|other| (read, write, other)));
    process_group(command);
    #[cfg(unix)]
    let own = started_as();
    #[cfg(unix)]
    {
        command.env(&own, "1");
        use std::os::unix::process::CommandExt as _;
        // SAFETY: it only sets a limit of the new process.
        unsafe {
            command.pre_exec(|| {
                crate::child_signal_guard::leave_no_core();
                Ok(())
            });
        }
    }
    let started = Instant::now();
    let launched = pipe.and_then(|(read, write, other)| {
        command.stdin(Stdio::null()).stdout(write).stderr(other);
        // fault-site: swift-judge.start
        command.launch().map(|child| (child, read))
    });
    // The ends that it writes to are its own from here on.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let (mut child, read) = match launched {
        Ok(launched) => launched,
        Err(error) => return failed(error.to_string()),
    };
    let _registered = register_group(&child);
    let (tell, told) = mpsc::channel();
    let (at_end, end) = mpsc::channel::<()>();
    let heard = Arc::new(Mutex::new(Heard::default()));
    let hears = heard.clone();
    crate::threads::background(move || {
        let _at_end = at_end;
        let mut read = BufReader::new(read);
        let mut line = Vec::new();
        while read
            .read_until(b'\n', &mut line)
            .is_ok_and(|count| count > 0)
        {
            let text = String::from_utf8_lossy(&line);
            let mut heard = hears.lock().expect("no thread panics");
            if let Some(name) = started_in(&text) {
                heard.running = Some(name);
                // Charge the short attempt from the first XCTest case.
                // Further announcements cannot move the deadline back.
                if let Some(budget) = case.take() {
                    let _ = tell.send(Notice::CaseDeadline(
                        started.elapsed().saturating_add(budget),
                    ));
                }
            }
            heard.ran = heard.ran.max(ran_in(&text).unwrap_or_default());
            if !text.trim().is_empty() {
                heard.last = text.trim().chars().take(300).collect();
            }
            if stops && heard.failure.is_none() && says_failed(&text) {
                let text = text.trim().chars().take(300).collect();
                heard.failure = Some((text, heard.running.clone()));
                let _ = tell.send(Notice::Failure);
            }
            line.clear();
        }
    });
    let mut late = None;
    let mut exceeded = false;
    let status = loop {
        let mut poll = || child.try_wait().ok().flatten();
        let finished = match told.recv_timeout(LOOK) {
            Ok(Notice::Failure) => break None,
            Ok(Notice::CaseDeadline(deadline)) => {
                limit = limit.min(deadline);
                poll()
            }
            // Output often ends with the test. Keep polling if the test
            // closed its pipes early, without spinning on the closed channel.
            Err(mpsc::RecvTimeoutError::Disconnected) => poll().or_else(|| {
                std::thread::sleep(LOOK);
                poll()
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => poll(),
        };
        if finished.is_some() {
            break finished;
        }
        if started.elapsed() > limit {
            late = Some(format!("no end after {:.0} s", limit.as_secs_f64()));
        } else if memory_of(child.id()).is_some_and(|has| has > memory) {
            exceeded = true;
            break None;
        }
        if late.is_some() {
            break None;
        }
    };
    // What it started and left behind would keep the pipe open. On Linux
    // `swift test` starts the tests in a group of their own.
    if status.is_none() {
        kill_tree(&mut child);
        let _ = child.wait();
    } else {
        kill_group(&mut child);
    }
    // What a process that is gone left in such a group is found by what it was
    // started with, once it is seen to hold the pipe open.
    #[cfg(unix)]
    if end.recv_timeout(LEFT) == Err(mpsc::RecvTimeoutError::Timeout) {
        let was_given = |environment: &[OsString]| value_in(environment, &own).is_some();
        crate::last_resort::end(was_given);
    }
    let _ = end.recv_timeout(LEFT);
    let heard = std::mem::take(&mut *heard.lock().expect("no thread panics"));
    let ended = match (heard.failure, late, status) {
        (Some((line, running)), ..) => Ended::Failed(line, running),
        (None, _, _) if exceeded => return None,
        (None, Some(why), _) => Ended::Late(why, heard.running),
        (None, None, Some(status)) if status.success() => Ended::Passed,
        (None, None, status) => {
            let how = status.map(|status| status.to_string());
            let how = [how.unwrap_or_default(), heard.last];
            Ended::Failed(how.join(": "), heard.running)
        }
    };
    Some((ended, heard.ran))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_passes_can_identify_a_test_but_only_if_it_ran() {
        use CandidateReason::{Infected, NotExact, Unattributed, Unknown};

        let candidates = [Unknown, Infected, NotExact, Unattributed, Unknown, Unknown]
            .into_iter()
            .enumerate()
            .map(|(test, reason)| Candidate { test, reason })
            .collect::<Vec<_>>();
        let places = HashMap::from([(0, 3), (1, 1), (2, 0), (3, 5), (4, 2)]);
        let mut ran = [false, false, true, false, true, true];
        // Test 5 did not pass here. Of the two without their own evidence
        // only test 3 reached the switch. One more did so outside the plan.
        assert_eq!(select(&candidates, &places, &mut ran), [3, 1, 5, 2, 4]);
        // Without any prior candidates the new run can still find tests.
        assert_eq!(select(&[], &places, &mut [false, true, true]), [1, 2]);
    }

    #[test]
    fn only_a_repeated_failure_with_passing_controls_counts_in_isolation() {
        let failed = || Ended::Failed("issue".into(), None);
        let mut counts = [0; 2];
        let result = isolated_failure(|changed| {
            counts[usize::from(changed)] += 1;
            if changed { failed() } else { Ended::Passed }
        });
        assert_eq!(result.as_deref(), Some("issue"));
        assert_eq!(counts, [TRIED, TIMES]);
        assert_eq!(isolated_failure(|_| failed()), None);
        assert_eq!(isolated_failure(|_| Ended::Short), None);
        let mut attempts = 0;
        assert_eq!(
            isolated_failure(|_| {
                attempts += 1;
                if attempts == 1 {
                    failed()
                } else {
                    Ended::Late("busy".into(), None)
                }
            }),
            None
        );
    }

    #[test]
    fn a_full_command_must_time_out_or_fail_twice() {
        let failed = || Ended::Failed("issue".into(), None);
        let late = || Ended::Late("busy".into(), None);
        let check = |attempts: Vec<Ended>| {
            let mut steps = attempts.into_iter();
            let result = whole_result(|| steps.next().unwrap());
            assert_eq!(steps.len(), 0);
            result
        };
        assert_eq!(check(vec![late(), Ended::Passed]), Said::Survived);
        assert_eq!(check(vec![failed(), Ended::Short]), Said::Survived);
        assert_eq!(check(vec![failed(), late(), Ended::Passed]), Said::Survived);
        assert_eq!(check(vec![late(), late()]), Said::Late("busy".into()));
        assert_eq!(
            check(vec![late(), failed(), Ended::Late("again".into(), None)]),
            Said::Late("again".into())
        );
        let killed = Said::Killed {
            line: String::new(),
            by: None,
        };
        assert_eq!(check(vec![failed(), failed()]), killed);
        assert_eq!(check(vec![failed(), late(), failed()]), killed);
    }

    #[test]
    fn timeouts_and_failures_need_their_own_repeats() {
        let failed = Said::Killed {
            line: "issue".into(),
            by: Some(0),
        };
        let late = Said::Late("busy".into());
        let check = |each_time, sequence: &[&Said], expected, controls| {
            let mut steps = sequence.iter();
            let mut unchanged = 0;
            let verdict = retried(
                each_time,
                |changed| {
                    if changed {
                        return (*steps.next().unwrap()).clone();
                    }
                    unchanged += 1;
                    Said::Survived
                },
                |_| unreachable!(),
            );
            assert_eq!(steps.len(), 0);
            assert_eq!(&verdict, expected);
            assert_eq!(unchanged, controls);
        };
        let pass = Said::Survived;
        check(false, &[&late, &late, &failed, &late], &late, TRIED);
        check(true, &[&failed, &late, &failed, &failed], &failed, TRIED);
        check(true, &[&pass, &failed, &failed, &failed], &failed, TRIED);
        check(true, &[&failed, &failed, &failed], &failed, 0);
        check(
            false,
            &[
                &failed, &late, &failed, &late, &pass, &pass, &pass, &pass, &pass, &pass,
            ],
            &pass,
            0,
        );
    }

    #[test]
    fn no_failures_leave_nothing_to_recheck() {
        assert_eq!(apart(&[], |_, _| unreachable!()), Said::Survived);
    }

    #[test]
    fn unrelated_failures_cannot_hide_a_consistent_kill() {
        let killed = |test| Said::Killed {
            by: Some(test),
            line: String::new(),
        };
        let failure = || Ended::Failed(String::new(), None);
        let answers = [killed(0), killed(0), killed(1)];
        let mut counts = [[0; 2]; 2];
        let result = apart(&answers, |test, changed| {
            counts[test][usize::from(changed)] += 1;
            if test == 0 || changed {
                failure()
            } else {
                Ended::Passed
            }
        });
        assert_eq!(result, killed(1));
        assert_eq!(counts, [[1, TIMES], [TRIED, TIMES]]);
        let mut asked = 0;
        let result = apart(&[Said::Late(String::new()), killed(0)], |_, _| {
            asked += 1;
            if asked < TIMES {
                failure()
            } else {
                Ended::Short
            }
        });
        assert_eq!(result, Said::Survived);
        assert_eq!(asked, TIMES);
        assert_eq!(apart(&answers, |_, _| failure()), Said::Survived);
    }

    #[test]
    fn four_linux_workers_leave_room_for_other_mutants_during_timeouts() {
        for (cpus, linux, other) in [
            (1, 1, 1),
            (2, 1, 1),
            (3, 1, 1),
            (4, 4, 2),
            (6, 4, 3),
            (8, 4, 4),
            (16, 8, 8),
        ] {
            assert_eq!(default_workers(cpus, true), (linux, other));
            assert_eq!(default_workers(cpus, false), (other, other));
        }
    }

    #[test]
    fn long_suites_and_small_containers_keep_their_turns() {
        let short = SPARE / 2 - Duration::from_millis(1);
        let share = 2 << 30;
        assert!(can_share(short, share, |_| None));
        assert!(can_share(short, share, |_| Some("max\n".into())));
        assert!(can_share(short, share, |_| Some(format!(
            "{}\n",
            share * 9
        ))));
        assert!(!can_share(SPARE / 2, share, |_| None));
        assert!(!can_share(short, 1 << 30, |_| None));
        for file in ["memory.max", "memory.limit_in_bytes"] {
            assert!(!can_share(short, share, |path| path
                .ends_with(file)
                .then(|| (share * 9 - 1).to_string())));
        }
    }

    #[test]
    fn only_a_small_linux_runner_with_room_can_start_extra_tests() {
        assert_eq!(schedule(4, true, None, true), (4, 2, 8));
        assert_eq!(schedule(6, true, None, true), (4, 3, 8));
        assert_eq!(schedule(4, true, None, false), (4, 2, 4));
        assert_eq!(schedule(4, false, None, true), (2, 2, 2));
        assert_eq!(schedule(2, true, None, true), (1, 1, 1));
        assert_eq!(schedule(8, true, None, true), (4, 4, 4));
        assert_eq!(schedule(4, true, Some(2), true), (2, 2, 2));
        assert_eq!(schedule(4, true, Some(usize::MAX), true), (4, 4, 4));
    }

    #[test]
    fn only_slow_tests_can_share_their_turn() {
        let starts = Starts::default();
        let slow = Duration::from_millis(5);
        let first = starts.start(1, 1, slow);
        let began = starts.recent.lock().unwrap()[0].1;
        let second = starts.start(2, 1, slow);
        assert!(began.elapsed() >= slow);
        drop(first);
        assert_eq!(starts.recent.lock().unwrap()[0].0, 2);
        drop(second);
        assert!(starts.recent.lock().unwrap().is_empty());
    }

    #[test]
    fn extra_workers_do_not_lower_the_limit_for_a_verdict() {
        let room = RwLock::new(());
        let passed = (Ended::Passed, 1);
        let mut tried = Vec::new();
        let answer = with_room(&room, 3, 5, |limit| {
            tried.push(limit);
            assert!(room.try_write().is_err());
            if limit == 3 {
                None
            } else {
                assert!(room.try_read().is_err());
                Some(passed.clone())
            }
        });
        assert_eq!(tried, [3, 5]);
        assert_eq!(answer, passed);
        let once = with_room(&room, 3, 5, |limit| {
            assert_eq!(limit, 3);
            Some(passed.clone())
        });
        assert_eq!(once, passed);
        assert_eq!(with_room(&room, 3, 5, |_| None), out_of_memory(5));
        assert_eq!(with_room(&room, 3, 3, |_| None), out_of_memory(3));
    }

    #[test]
    fn one_failure_after_a_pass_is_evidence_for_a_comparison_only() {
        let killed = Said::Killed {
            line: "issue".into(),
            by: Some(1),
        };
        for other in [Said::Survived, Said::Late("busy".into()), Said::Unclear] {
            assert_eq!(replay_pass(other, || panic!("no failure")), Said::Survived);
        }
        assert_eq!(
            replay_pass(killed.clone(), || Said::Survived),
            Said::Survived
        );
        assert_eq!(replay_pass(killed.clone(), || killed.clone()), killed);
    }

    #[test]
    fn only_long_selections_get_a_short_first_group() {
        let costs = [5, 800, 44, 0, 7];
        let first = |order: &[usize]| first_group(order, |test| costs[test]);
        assert_eq!(first(&[0, 1, 2, 3, 4]), [0, 2, 3]);
        assert_eq!(first(&[4, 3, 0, 2, 1]), [4, 3, 0]);
        assert!(first(&[2, 0, 4]).is_empty());
        assert!(first(&[1]).is_empty());
        assert!(first(&[]).is_empty());
    }

    #[test]
    fn a_stalled_short_group_must_not_hide_the_fastest_package_test() {
        // The same eight cases measured on two runners. Only the slower
        // runner had enough work left over to try a short group first.
        let group = [0, 1, 2, 3, 4, 5, 6, 7];
        for (costs, early) in [
            ([12, 98, 181, 1, 12, 13, 13, 13], false),
            ([18, 160, 293, 1, 20, 22, 20, 22], true),
        ] {
            let tests = costs.map(|milliseconds| Test {
                name: String::new(),
                id: String::new(),
                is_xctest: true,
                milliseconds,
                place: None,
            });
            let short = first_group(&group, |i| costs[i]);
            assert_eq!(short.contains(&0) && short.contains(&3), early);
            assert_eq!(quick_cases(0, &group, &tests, true, None), [3, 0]);
        }
    }

    #[test]
    fn a_package_pair_tries_the_other_case_even_after_a_slow_measurement() {
        let mut tests = [0, 50, 100, 500, 51, 1, 2, 0].map(|milliseconds| Test {
            name: String::new(),
            id: String::new(),
            is_xctest: true,
            milliseconds,
            place: None,
        });
        tests[0].name = "Shop.Sequence/testAll".into();
        tests[2].name = "Shop.Sequence/testFirst".into();
        tests[5].is_xctest = false;
        tests[6].is_xctest = false;
        let quick = |order: &[usize]| quick_cases(0, order, &tests, true, None);
        assert!(quick_cases(NONE, &[1, 2], &tests, true, None).is_empty());
        assert!(quick(&[5, 6]).is_empty());
        assert_eq!(quick(&[2, 1, 0]), [0, 1]);
        assert_eq!(quick(&[1, 7, 0]), [7, 0]);
        assert_eq!(quick_cases(0, &[1, 7, 0], &tests, false, None), [7]);
        assert_eq!(quick_cases(0, &[1, 2], &tests, false, None), [1]);
        assert_eq!(quick(&[1, 2]), [1, 2]);
        let order = |running| quick_cases(0, &[0, 2], &tests, true, Some(running));
        assert_eq!(order(".Sequence/testAll"), [2, 0]);
        assert_eq!(order(".Sequence/testFirst"), [0, 2]);
        assert_eq!(order(".Other/testAll"), [0, 2]);
        assert_eq!(
            quick_cases(0, &[0, 1, 7], &tests, true, Some(".Sequence/testAll")),
            [7, 0]
        );
        assert_eq!(quick(&[0, 2, 4]), [0]);
        assert_eq!(quick(&[0, 3]), [0, 3]);
        assert!(quick_cases(0, &[0, 3], &tests, false, None).is_empty());
        assert_eq!(quick(&[2, 4]), [4, 2]);
        assert!(quick(&[0]).is_empty());
        assert!(quick(&[]).is_empty());
    }

    #[test]
    fn a_short_selection_needs_a_repeated_named_failure_and_both_controls() {
        let failed = Ended::Failed("mismatch".into(), Some("testThird".into()));
        let confirm = |missing, named, group: &Ended, alone: &Ended, unsound| {
            confirmed_failure(
                &[1, 3],
                |tests| {
                    (tests.len() != missing).then(|| Start {
                        program: PathBuf::from("tests"),
                        arguments: Vec::new(),
                        tests: tests.to_vec(),
                    })
                },
                |start| match start.tests.as_slice() {
                    [1, 3] => group.clone(),
                    [3] => alone.clone(),
                    unexpected => panic!("unexpected selection {unexpected:?}"),
                },
                |line, running, tests| {
                    assert_eq!((line, running), ("mismatch", Some("testThird")));
                    assert_eq!(tests, [1, 3]);
                    named
                },
                |start| start.tests.len() != unsound,
            )
        };
        let by = Some(3);
        assert_eq!(
            confirm(0, by, &failed, &failed, 0),
            Some(Said::Killed {
                line: "mismatch".into(),
                by
            }),
        );
        assert_eq!(confirm(0, None, &failed, &failed, 0), None);
        for size in [1, 2] {
            assert_eq!(confirm(size, by, &failed, &failed, 0), None);
            assert_eq!(confirm(0, by, &failed, &failed, size), None);
        }
        for other in [
            Ended::Passed,
            Ended::Short,
            Ended::Late("timeout".into(), None),
        ] {
            assert_eq!(confirm(0, by, &other, &failed, 0), None);
            assert_eq!(confirm(0, by, &failed, &other, 0), None);
        }
    }

    #[test]
    fn a_program_of_tests_is_known_by_its_name() {
        let named = format!("supercov-swift-judge-{}", std::process::id());
        let root = std::env::temp_dir().join(named);
        std::fs::create_dir_all(root.join("Directory-test-runner")).unwrap();
        for file in ["ShopTests-test-runner", "Old.xctest", "Shop.swiftmodule"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let of = |file: &str| bundle_at(&root.join(file)).map(|bundle| bundle.name);
        assert_eq!(of("Old.xctest").as_deref(), Some("Old"));
        let ours = (!cfg!(target_os = "macos")).then_some("ShopTests");
        assert_eq!(of("ShopTests-test-runner").as_deref(), ours);
        for other in ["Directory-test-runner", "Shop.swiftmodule", ".."] {
            assert_eq!(of(other), None, "{other}");
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(for_xctest(Path::new("Old.xctest")).is_empty());
            assert_eq!(for_xctest(Path::new("Shop-test-runner")).len(), 2);
            assert_eq!(for_xctest(Path::new("runner")).len(), 2);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failure_names_where_it_is() {
        let said = "✘ Test sum() recorded an issue at PricesTests.swift:12:3: no";
        assert_eq!(place_of(said), Some(("PricesTests.swift".into(), 12)));
        for said in [
            "at 12:3",
            "looked at 12:3",
            "looked at A.swift",
            "at A.swift:b:c",
            "looked at A.swift:b:c",
        ] {
            assert_eq!(place_of(said), None, "{said}");
        }
    }

    #[test]
    fn a_failure_is_the_same_one_at_another_time() {
        for (one, other) in [
            ("failed after 0.123 seconds", "failed after 12.4 seconds"),
            (
                "object 0x1f3 at A.swift:12:3",
                "object 0x7f9 at A.swift:12:3",
            ),
        ] {
            assert_eq!(shape(one), shape(other), "{one}");
        }
        assert_ne!(shape("A.swift:12:3"), shape("A.swift:13:3"));
    }

    #[test]
    fn what_test_libraries_write_is_read() {
        for (line, failed) in [
            (
                "/a/B.swift:3: error: -[M.C test] : XCTAssertEqual failed",
                true,
            ),
            ("✘ Test a() recorded an issue at B.swift:3:1", true),
            ("B.swift:3: Fatal error: Index out of range", true),
            ("✘ Test a() failed after 0.001 seconds with 1 issue.", true),
            ("the download failed after 3 tries", false),
            ("Test a() passed after 0.001 seconds.", false),
        ] {
            assert_eq!(says_failed(line), failed, "{line}");
        }
        for (line, running) in [
            ("Test Case '-[M.C test]' started.", Some(".C/test")),
            ("Test Case 'C.test' started at 2026-12-27", Some(".C/test")),
            ("Test Case '-[M.C test]' passed (0.001 seconds).", None),
            ("Test Suite 'All tests' started.", None),
            ("Test Case 'x' started", None),
            ("Test Case 'x", None),
        ] {
            assert_eq!(started_in(line).as_deref(), running, "{line}");
        }
        for (line, ran) in [
            ("\t Executed 3 tests, with 0 failures", Some(3)),
            ("Test run with 1 test in 1 suite passed", Some(1)),
            ("Executed 3 statements", None),
            ("Executed many tests", None),
            ("Executed", None),
            ("Executed 3", None),
        ] {
            assert_eq!(ran_in(line), ran, "{line}");
        }
    }

    #[test]
    fn a_filter_finds_only_the_test_it_names() {
        assert_eq!(escaped("Shop.A/`a+b`"), "Shop\\.A/`a\\+b`");
        assert_eq!(escaped("Shop.a_b/é"), "Shop\\.a_b/é");
    }

    #[test]
    fn swift_filters_match_complete_names_even_when_one_is_a_prefix() {
        assert!(swift_filters(std::iter::empty()).is_empty());
        let names = ["Shop.A/run()", "Shop.A/runMore(_:)", "Shop.A/run+|?()"];
        assert_eq!(
            swift_filters(names.into_iter()),
            words(&["--filter", r"^Shop\.A/run(?:\(|More\(|\+\|\?\()"])
        );
        let names = ["Shop.A/one()", "Shop.B/two()", "Other.A/one()"];
        assert_eq!(
            swift_filters(names.into_iter()),
            words(&[
                "--filter",
                r"^(?:Shop\.A/one\(|Shop\.B/two\(|Other\.A/one\()"
            ])
        );
        let mut names = vec!["Shop.A/same()"; 8];
        names.push("Shop.A/last()");
        let args = swift_filters(names.into_iter());
        assert_eq!(args.len(), 4);
        assert_eq!(&args[2..], words(&["--filter", r"^Shop\.A/last\("]));
    }

    #[test]
    fn swift_filters_leave_unicode_and_long_names_whole() {
        let names = ["Shop.A/café()", "Shop.A/cafe\u{301}()"];
        assert_eq!(
            swift_filters(names.into_iter()),
            words(&[
                "--filter",
                r"^Shop\.A/café\(",
                "--filter",
                "^Shop\\.A/cafe\u{301}\\("
            ])
        );
        let long = "x".repeat(4097);
        let args = swift_filters([long.as_str(), "x"].into_iter());
        assert_eq!(
            args,
            words(&["--filter", &format!("^{long}\\("), "--filter", r"^x\("])
        );
    }

    #[test]
    fn tests_may_take_a_multiple_of_what_they_took() {
        let took = Duration::from_secs(4);
        assert_eq!(limit(2.0, took), Duration::from_secs(18));
        assert_eq!(limit(0.1, took), Duration::from_secs(14));
        assert!(memory_of_one(1 << 20) >= 1 << 30);
        #[cfg(unix)]
        assert!(memory_of(std::process::id()).is_some_and(|has| has > 1 << 20));
        assert_eq!(memory_of(u32::MAX >> 1), None);
    }

    #[cfg(unix)]
    fn sh(script: &str, seconds: u64, memory: u64, stops: bool) -> (Ended, usize) {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        watched(&mut command, Duration::from_secs(seconds), memory, stops)
    }

    #[cfg(unix)]
    #[test]
    fn setup_does_not_use_up_the_first_isolated_case() {
        let process = Duration::from_secs(9);
        let quick = Some(first_check(Some(".C/blocked")));
        assert_eq!(deadlines(process, quick), (process, Some(QUICK_CHECK)));
        assert_eq!(
            deadlines(process, Some(first_check(None))),
            (QUICK_CHECK, None)
        );
        assert_eq!(deadlines(process, None), (process, None));

        let watch = |script: &str, whole, case| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            observed(&mut command, whole, u64::MAX, true, Some(case))
                .unwrap()
                .0
        };
        let brief = Duration::from_millis(40);
        let slow_setup =
            "sleep 0.2; printf \"Test Case 'C.check' started\\na.swift:1: error: no\\n\"";
        assert_eq!(
            watch(slow_setup, process, brief),
            Ended::Failed("a.swift:1: error: no".into(), Some(".C/check".into()))
        );
        let stuck = "echo \"Test Case 'C.stuck' started\"; sleep 60";
        let since = Instant::now();
        let Ended::Late(_, name) = watch(stuck, process, brief) else {
            panic!("the case must time out");
        };
        assert_eq!(name.as_deref(), Some(".C/stuck"));
        assert!(since.elapsed() < process);
        // A case announcement may shorten the ordinary limit, never extend it.
        assert_eq!(
            watch(stuck, Duration::from_secs(1), process),
            Ended::Late("no end after 1 s".into(), Some(".C/stuck".into()))
        );
        // Even a process that never announces a case has a deadline.
        assert_eq!(
            watch("sleep 60", Duration::ZERO, process),
            Ended::Late("no end after 0 s".into(), None)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_test_process_is_ended_once_it_has_said_enough() {
        let most = u64::MAX;
        let passed = "echo; echo 'Executed 2 tests, with 0 failures'";
        assert_eq!(sh(passed, 9, most, true), (Ended::Passed, 2));
        // A crash is over at once, whatever would keep what it leaves.
        #[cfg(target_os = "linux")]
        {
            let limited = "grep -Eq 'core file size +1 +1 ' /proc/self/limits";
            assert_eq!(sh(limited, 9, most, true).0, Ended::Passed);
        }
        // What closed its output has not ended.
        let quiet = "exec >&- 2>&-; sleep 0.1";
        assert_eq!(sh(quiet, 9, most, true), (Ended::Passed, 0));
        assert_eq!(
            sh("exec >&- 2>&-; sleep 0.1; exit 7", 9, most, true),
            (Ended::Failed("exit status: 7: ".into(), None), 0)
        );
        let failing = "echo \"Test Case 'C.test' started\"; echo 'a.swift:1: error: no'; sleep 60";
        assert_eq!(
            sh(failing, 50, most, true).0,
            Ended::Failed("a.swift:1: error: no".into(), Some(".C/test".into()))
        );
        // A command of the user's ends as it does, whatever it says.
        assert_eq!(sh("echo 'a: error: no'", 9, most, false).0, Ended::Passed);
        let ended = sh("echo no; exit 3", 9, most, true).0;
        assert_eq!(ended, Ended::Failed("exit status: 3: no".into(), None));
        // A crash is of the test that ran.
        let crashing = "echo \"Test Case 'C.test' started\"; exit 3";
        let Ended::Failed(_, running) = sh(crashing, 9, most, true).0 else {
            panic!("it failed");
        };
        assert_eq!(running.as_deref(), Some(".C/test"));
        let late = |why: &str| Ended::Late(why.into(), None);
        // What it started in a group of its own ends with it, and holds
        // nothing up where it is the only one that is left.
        let apart = "perl -e 'setpgrp; sleep 60' & echo $! > \"$0\"; ";
        let place = std::env::temp_dir().join(format!("supercov-apart-{}", std::process::id()));
        let apart_then = |then: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", &format!("{apart}{then}")]).arg(&place);
            let ended = watched(&mut command, Duration::from_secs(1), most, false).0;
            let started = std::fs::read_to_string(&place).unwrap();
            (ended, started.trim().parse::<i32>().unwrap())
        };
        let since = Instant::now();
        let (ended, started) = apart_then("wait");
        assert_eq!(ended, late("no end after 1 s"));
        // SAFETY: signal 0 only asks whether there is such a process.
        let is_there = |process| unsafe { libc::kill(process, 0) } == 0;
        while is_there(started) {
            assert!(
                since.elapsed() < Duration::from_secs(9),
                "it is still there"
            );
            std::thread::sleep(LOOK);
        }
        let (ended, started) = apart_then("sleep 0.3; echo no; exit 3");
        assert_eq!(ended, Ended::Failed("exit status: 3: no".into(), None));
        // macOS shows nobody what its own programs were started with, and this
        // is one of them; a program of tests is not.
        #[cfg(target_os = "macos")]
        // SAFETY: it was started here.
        unsafe {
            libc::kill(started, libc::SIGKILL);
        }
        let since = Instant::now();
        while is_there(started) {
            assert!(since.elapsed() < Duration::from_secs(9), "it was left");
            std::thread::sleep(LOOK);
        }
        std::fs::remove_file(&place).unwrap();
        assert_eq!(sh("sleep 60", 0, most, true).0, late("no end after 0 s"));
        assert_eq!(
            sh(
                "echo \"Test Case 'C.blocked' started\"; sleep 60",
                1,
                most,
                true
            )
            .0,
            Ended::Late("no end after 1 s".into(), Some(".C/blocked".into()))
        );
        assert_eq!(
            sh("sleep 60", 50, 1024, true).0,
            late("no end at 0 MB of memory")
        );
        let mut nothing = Command::new("/nowhere/at/all");
        let (ended, _) = watched(&mut nothing, Duration::from_secs(1), most, true);
        assert!(matches!(ended, Ended::Failed(..)), "{ended:?}");
    }
}
