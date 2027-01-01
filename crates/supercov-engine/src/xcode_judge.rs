//! Which of an Xcode project's mutants its tests notice.
//!
//! An app, and all that runs in a simulator, takes a second and more to start.
//! So one process of a test bundle takes many mutants, one after the other
//! (`runtime/swift/xcode/SupercovHost.swift`), and a new one goes on where a
//! mutant ended it. A mutant is killed there when its tests fail with it, pass
//! without it, and fail with it again. Every other answer may be of what an
//! earlier mutant left in the process, so that mutant gets a process of its
//! own then, as those of a package do (`crate::swift_judge`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::fault_fs as fs;
use crate::swift_build::{Built, evidence_in, write};
use crate::swift_judge::{Ended, Judged, NONE, Said, Start, Trial, watched};
use crate::swift_tools::MUTANT_VARIABLE;

/// How many mutants one process is asked for.
const TOGETHER: usize = 200;

/// How often all tests have to fail with a mutant and pass without one.
const CERTAIN: usize = 3;

/// What it takes to start one, at most.
const STARTING: Duration = Duration::from_secs(60);

/// What a bundle of tests ran in when the tests ran without a mutant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Host {
    /// The bundle's code.
    binary: PathBuf,
    /// The app that has the bundle in it.
    app: Option<PathBuf>,
    /// The simulator, by its number, name and system.
    device: Option<[String; 3]>,
    directory: PathBuf,
}

impl Host {
    /// Of what `runtime/swift/xcode/start.c` noted.
    fn of(note: &str) -> Option<Self> {
        let mut lines = note.lines();
        let program = lines.next()?;
        let device = lines.next()?.splitn(3, '\t').map(str::to_owned);
        let device = device.collect::<Vec<_>>().try_into().ok();
        let directory = lines.next()?.into();
        let binary = lines.next()?;
        let app = binary
            .split_once(".app/")
            .map(|(app, _)| format!("{app}.app"));
        // An app with UI tests in it is no part of the project.
        let app = app.filter(|app| program.starts_with(app.as_str()));
        Some(Self {
            binary: binary.into(),
            app: app.map(PathBuf::from),
            device: device.filter(|[number, ..]: &[String; 3]| !number.is_empty()),
            directory,
        })
    }

    fn module(&self) -> String {
        let name = self.binary.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let letters = name.chars();
        letters
            .map(|letter| {
                if letter.is_alphanumeric() {
                    letter
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// Whether two of them would be in each other's way.
    fn is_alone(&self) -> bool {
        self.app.is_some()
    }
}

/// What each bundle of tests of the run in `place` ran in.
pub(crate) fn hosts_of(place: &Path) -> Vec<Host> {
    // fault-site: xcode-judge.hosts
    let entries = fs::read_dir(evidence_in(place)).into_iter().flatten();
    let notes = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|end| end == "host"));
    let mut hosts = notes
        .filter_map(|path| Host::of(&fs::read_to_string(path).ok()?))
        .collect::<Vec<_>>();
    hosts.sort_by(|one, other| one.binary.cmp(&other.binary));
    hosts.dedup_by(|one, other| one.binary == other.binary);
    hosts
}

/// Whether a program that is none of `hosts` ran code of the project, such as
/// an app that a UI test started.
pub(crate) fn has_others(place: &Path) -> bool {
    let entries = fs::read_dir(evidence_in(place)).into_iter().flatten();
    let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let names = names.collect::<Vec<_>>();
    let mut processes = names.iter().filter_map(|name| {
        let (process, _) = name.strip_suffix(".hits")?.split_once('-')?;
        Some(format!("{process}.host"))
    });
    processes.any(|note| !names.contains(&note))
}

/// The words of a command that runs all tests once more, with its results at
/// `results`: Xcode writes none to a place that is taken.
pub(crate) fn once_more(arguments: &[OsString], results: &Path) -> Vec<OsString> {
    let mut words = arguments.to_vec();
    let at = words.iter().position(|word| word == "-resultBundlePath");
    if let Some(value) = at.and_then(|at| words.get_mut(at + 1)) {
        *value = results.into();
    }
    words
}

/// The devices of `simctl list devices -j`: the number of the one that `of`
/// is, or that it is a copy of.
fn original(told: &Value, of: &[String; 3]) -> Option<String> {
    let [number, name, system] = of;
    let end = format!("-{}", system.replace('.', "-"));
    let systems = told["devices"].as_object()?;
    let all = systems.iter().flat_map(|(system, devices)| {
        let devices = devices.as_array().into_iter().flatten();
        devices.map(move |device| (system, device))
    });
    let mut all = all.map(|(system, device)| {
        let of = |what: &str| device[what].as_str().unwrap_or_default();
        (system.ends_with(&end), of("name"), of("udid"))
    });
    if all.clone().any(|(_, _, one)| one == number) {
        return Some(number.clone());
    }
    // `Clone 2 of iPhone 17`.
    let name = name.split_once(" of ").map_or(&**name, |(_, name)| name);
    let same = all.find(|(is_it, one, _)| *is_it && *one == name);
    same.map(|(_, _, number)| number.to_owned())
}

/// Readies the simulators that `hosts` ran in: Xcode may have taken copies of
/// one, which are gone or out of reach, with the app in them.
pub(crate) fn settled(built: &Built, mut hosts: Vec<Host>) -> Vec<Host> {
    if hosts.iter().all(|host| host.device.is_none()) {
        return hosts;
    }
    let simctl = |words: &[&str]| {
        let words = [&["simctl"], words].concat();
        built.toolchain.run("xcrun", &words, None)
    };
    let told = simctl(&["list", "devices", "-j"]).ok();
    let told = told.and_then(|told| serde_json::from_slice::<Value>(&told.stdout).ok());
    let told = told.unwrap_or_default();
    for host in &mut hosts {
        let Some(device) = &mut host.device else {
            continue;
        };
        if let Some(number) = original(&told, device) {
            device[0] = number;
        }
        // Started where it is not, and waited for.
        let mut done = simctl(&["bootstatus", &device[0], "-b"]);
        if let Some(app) = &mut host.app {
            let name = app.file_name().unwrap_or_default();
            let inside = host.binary.strip_prefix(&*app).map(Path::to_owned);
            let products = built
                .copy
                .join(&built.package.output)
                .join("Build/Products");
            let places = fs::read_dir(products).into_iter().flatten().flatten();
            let places = places.map(|place| place.path().join(name));
            let mut places = places
                .filter(|place| place.is_dir() && place.to_string_lossy().contains("simulator"));
            if let (Some(product), Ok(inside)) = (places.next(), inside) {
                let path = product.display().to_string();
                done = done.and_then(|_| simctl(&["install", &device[0], &path]));
                host.binary = product.join(inside);
                *app = product;
            }
        }
        if let Err(why) = done {
            eprintln!("[supercov] the simulator {} is not ready: {why}", device[1]);
        }
    }
    hosts
}

/// What a process answered of one line of its plan.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    Begun,
    Passed,
    /// With the test that failed, where one is known.
    Failed(String),
    Killed(String),
    Late,
    Unclear,
}

fn answers(text: &str) -> Vec<Answer> {
    let read = |line: &str| {
        let mut words = line.split('\t').skip(1);
        let how = words.next()?;
        let test = words.next().unwrap_or_default().to_owned();
        Some(match how {
            "begin" => Answer::Begun,
            "passed" => Answer::Passed,
            "failed" => Answer::Failed(test),
            "killed" => Answer::Killed(test),
            "late" => Answer::Late,
            _ => Answer::Unclear,
        })
    };
    text.lines().filter_map(read).collect()
}

/// A mutant's tests in one bundle, as a line of a plan.
struct Line {
    number: u32,
    limit: Duration,
    is_xctest: bool,
    names: Vec<String>,
}

impl std::fmt::Display for Line {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = if self.is_xctest { "x" } else { "t" };
        let (limit, names) = (self.limit.as_secs_f64(), self.names.join("\t"));
        writeln!(to, "{}\t{limit:.1}\t{kind}\t{names}", self.number)
    }
}

/// Gives each process a plan of its own name.
static PLANS: AtomicUsize = AtomicUsize::new(0);

/// A busy or incomplete run of a bundle cannot confirm an earlier failure.
fn confirms_failure(mutant: u32, mut run: impl FnMut(u32) -> Ended) -> bool {
    (1..CERTAIN).all(|_| run(NONE) == Ended::Passed && matches!(run(mutant), Ended::Failed(..)))
}

impl Trial<'_> {
    fn host_of(&self, test: usize) -> Option<usize> {
        let module = self.tests[test].name.split('.').next();
        let mut hosts = self.hosts.iter();
        hosts.position(|host| Some(host.module().as_str()) == module)
    }

    /// Judges the mutants whose tests are all in one bundle by many in a
    /// process, and returns those that are still to be judged.
    pub(crate) fn many_at_once<'j, 'p>(
        &self,
        judged: &'j [Judged<'p>],
        workers: usize,
    ) -> Vec<&'j Judged<'p>> {
        let mut groups = BTreeMap::<usize, Vec<&Judged>>::new();
        let mut rest = Vec::new();
        for mutant in judged {
            let mut hosts = mutant.tests.iter().map(|test| self.host_of(*test));
            let host = hosts.next().flatten();
            match host.filter(|_| hosts.all(|other| other == host)) {
                Some(host) => groups.entry(host).or_default().push(mutant),
                None => rest.push(mutant),
            }
        }
        for (host, mutants) in groups {
            let workers = if self.hosts[host].is_alone() {
                1
            } else {
                workers
            };
            let parts = mutants.len().div_ceil(workers).clamp(1, TOGETHER);
            let parts = mutants.chunks(parts).collect::<Vec<_>>();
            let left = crate::threads::parallel_map_up_to(&parts, workers, |mutants| {
                self.one_after_the_other(host, mutants)
            });
            rest.extend(left.into_iter().flatten());
        }
        rest
    }

    /// What all tests say of `mutant`, each bundle's in one process, where no
    /// other program ran any of the code: `None` where only the user's own
    /// command can tell.
    pub(crate) fn all_hosted(&self, mutant: u32) -> Option<Said> {
        if self.hosts.is_empty() || self.has_others {
            return None;
        }
        let tests = (0..self.tests.len()).collect::<Vec<_>>();
        let starts = self.hosted_starts(&tests, false);
        for start in &starts {
            match self.twice_late(start, mutant) {
                Ended::Passed => {}
                _ if !self.passes(start) => return None,
                Ended::Short => return None,
                Ended::Late(why, _) => return Some(Said::Late(why)),
                Ended::Failed(line, running) => {
                    // So many tests at once fail by themselves now and then.
                    if !confirms_failure(mutant, |number| self.one_hosted(start, number)) {
                        return None;
                    }
                    let by = self.culprit(&line, running.as_deref(), &start.tests);
                    return Some(Said::Killed { line, by });
                }
            }
        }
        Some(Said::Survived)
    }

    fn one_after_the_other<'j, 'p>(
        &self,
        host: usize,
        mutants: &[&'j Judged<'p>],
    ) -> Vec<&'j Judged<'p>> {
        let mut rest = Vec::new();
        let mut open = mutants
            .iter()
            .copied()
            .collect::<std::collections::VecDeque<_>>();
        while !open.is_empty() && !self.results.stopped() {
            let started = Instant::now();
            let lines = open.iter().flat_map(|mutant| {
                let starts = self.hosted_starts(&mutant.tests, false);
                let lines = starts.iter().map(|start| self.line(start, mutant.number));
                lines.collect::<Vec<_>>()
            });
            let lines = lines.collect::<Vec<_>>();
            let answers = self.answered(host, &lines, false);
            let mut said = BTreeMap::<u32, Vec<&Answer>>::new();
            let begun = answers.iter().scan(0, |begun, answer| {
                *begun += usize::from(*answer == Answer::Begun);
                Some((*begun, answer))
            });
            for (begun, answer) in begun.filter(|(_, answer)| **answer != Answer::Begun) {
                if let Some(line) = begun.checked_sub(1).and_then(|at| lines.get(at)) {
                    said.entry(line.number).or_default().push(answer);
                }
            }
            let begun = answers.iter().filter(|it| **it == Answer::Begun).count();
            if begun == 0 {
                // It does not even start.
                break;
            }
            let last = lines[begun.min(lines.len()) - 1].number;
            while let Some(mutant) = open.pop_front() {
                let said = said.remove(&mutant.number).unwrap_or_default();
                let killed = said.iter().find_map(|answer| match answer {
                    Answer::Killed(test) => Some(test),
                    _ => None,
                });
                match killed {
                    Some(test) => {
                        let by = mutant.tests.iter().copied();
                        let by = by.filter(|by| self.tests[*by].name == *test).min();
                        let line = String::new();
                        self.record(mutant, &Said::Killed { line, by }, started);
                    }
                    None => rest.push(mutant),
                }
                if mutant.number == last {
                    break;
                }
            }
        }
        rest.extend(open);
        rest
    }

    fn line(&self, start: &Start, number: u32) -> Line {
        Line {
            number,
            limit: crate::swift_judge::limit(self.factor, self.took(&start.tests)),
            is_xctest: self.tests[start.tests[0]].is_xctest,
            names: start
                .tests
                .iter()
                .map(|test| self.tests[*test].name.clone())
                .collect(),
        }
    }

    /// What starts `tests`: their bundle's code, once for each library.
    pub(crate) fn hosted_starts(&self, tests: &[usize], by_suite: bool) -> Vec<Start> {
        let mut groups = BTreeMap::<_, Vec<usize>>::new();
        for test in tests {
            let one = &self.tests[*test];
            let suite = one.name.rsplit_once('/').filter(|_| by_suite);
            let suite = suite.map(|(suite, _)| suite);
            if let Some(host) = self.host_of(*test) {
                let group = groups.entry((host, one.is_xctest, suite));
                group.or_default().push(*test);
            }
        }
        let starts = groups.into_iter().map(|((host, ..), tests)| Start {
            program: self.hosts[host].binary.clone(),
            arguments: Vec::new(),
            tests,
        });
        starts.collect()
    }

    /// Runs one process with the mutant of that number on from its start.
    pub(crate) fn one_hosted(&self, start: &Start, mutant: u32) -> Ended {
        let mut hosts = self.hosts.iter();
        let host = hosts.position(|host| host.binary == start.program);
        let Some(host) = host else {
            return Ended::Short;
        };
        let line = self.line(start, mutant);
        let limit = line.limit;
        let answers = self.answered(host, &[line], true);
        match answers.last() {
            Some(Answer::Passed) => Ended::Passed,
            Some(Answer::Failed(test)) => {
                let running = Some(test.clone()).filter(|test| !test.is_empty());
                Ended::Failed(format!("{test} failed"), running)
            }
            Some(Answer::Late) => {
                Ended::Late(format!("no end after {:.0} s", limit.as_secs_f64()), None)
            }
            Some(Answer::Begun) => Ended::Failed("the process ended".into(), None),
            _ => Ended::Short,
        }
    }

    /// Has one process of a bundle go through `lines`.
    fn answered(&self, host: usize, lines: &[Line], once: bool) -> Vec<Answer> {
        let host = &self.hosts[host];
        let _turn = host
            .is_alone()
            .then(|| self.turn.lock().expect("no thread panics"));
        let number = PLANS.fetch_add(1, Ordering::Relaxed);
        // An app that is kept in the sandbox can read and write there.
        let plan = evidence_in(&self.built.place).join(format!("{number}.plan"));
        let text = lines.iter().map(Line::to_string).collect::<String>();
        if write(&plan, text.as_bytes()).is_err() {
            return Vec::new();
        }
        let active = if once { lines[0].number } else { 0 };
        let Some(mut command) = self.command_in(host, &plan, active, once) else {
            return Vec::new();
        };
        self.starts.fetch_add(1, Ordering::Relaxed);
        // The process itself ends what takes too long.
        let limits = lines.iter().map(|line| line.limit).sum::<Duration>();
        let memory = if host.device.is_some() {
            u64::MAX
        } else {
            self.memory
        };
        let (ended, _) = watched(&mut command, STARTING + limits * 3, memory, false);
        let file = plan.with_extension("plan.answers");
        let told = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(&plan);
        let _ = fs::remove_file(&file);
        if let (true, Ended::Failed(why, _)) = (told.is_empty(), ended) {
            eprintln!(
                "[supercov] no test of {} could be run: {why}",
                host.module()
            );
        }
        answers(&told)
    }

    fn command_in(&self, host: &Host, plan: &Path, active: u32, once: bool) -> Option<Command> {
        let beside = host.binary.ancestors().find(|directory| {
            directory
                .extension()
                .is_some_and(|extension| extension == "xctest")
        });
        let beside = beside.and_then(Path::parent).unwrap_or(Path::new("/"));
        let module = host.module();
        let mut targets = self.built.package.targets.iter();
        let target = targets.find(|target| target.module == module)?;
        let (library, developer) = crate::xcode_build::library_of(&self.built.place, target);
        let frameworks = [
            beside.to_owned(),
            developer.join("Library/Frameworks"),
            developer.join("Library/PrivateFrameworks"),
        ];
        let mut given = vec![
            (MUTANT_VARIABLE, OsString::from(active.to_string())),
            ("SUPERCOV_SWIFT_PLAN", plan.into()),
            (
                "DYLD_FRAMEWORK_PATH",
                std::env::join_paths(frameworks).ok()?,
            ),
            ("DYLD_LIBRARY_PATH", developer.join("usr/lib").into()),
        ];
        if once {
            given.push(("SUPERCOV_SWIFT_ONCE", "1".into()));
        }
        let mut words = Vec::<OsString>::new();
        if let Some(device) = &host.device {
            let what = if host.app.is_some() {
                "launch"
            } else {
                "spawn"
            };
            words.extend(["/usr/bin/xcrun".into(), "simctl".into(), what.into()]);
            if host.app.is_some() {
                words.extend(["--console".into(), "--terminate-running-process".into()]);
            }
            words.push((&device[0]).into());
        }
        match &host.app {
            Some(app) => {
                let inside = host.binary.strip_prefix(app).ok()?;
                given.push(("SUPERCOV_SWIFT_HOST", inside.into()));
                words.push(match host.device {
                    Some(_) => self.identifier_of(&app.join("Info.plist"))?,
                    None => {
                        let name = app.file_stem()?;
                        app.join("Contents/MacOS").join(name).into()
                    }
                });
            }
            None => {
                words.push(library.join("host").into());
                words.push(host.binary.clone().into());
            }
        }
        let mut command = Command::new(&words[0]);
        command
            .args(&words[1..])
            .current_dir(&host.directory)
            .env_clear()
            .envs(self.environment.iter().map(|(name, value)| (name, value)));
        for (name, value) in given {
            match host.device {
                Some(_) => command.env(format!("SIMCTL_CHILD_{name}"), value),
                None => command.env(name, value),
            };
        }
        Some(command)
    }

    fn identifier_of(&self, plist: &Path) -> Option<OsString> {
        let path = plist.display().to_string();
        let words = ["-extract", "CFBundleIdentifier", "raw", "-o", "-", &path];
        let said = self.built.toolchain.run("plutil", &words, None).ok()?;
        Some(String::from_utf8_lossy(&said.stdout).trim().into())
    }
}

/// The words for all of the user's tests, with a mutant on in the processes
/// that Xcode starts for them.
pub(crate) fn variable() -> String {
    format!("TEST_RUNNER_{MUTANT_VARIABLE}")
}

/// Where the results of one more run of the user's command go.
pub(crate) fn results_in(built: &Built) -> PathBuf {
    let number = PLANS.fetch_add(1, Ordering::Relaxed);
    evidence_in(&built.place).join(format!("again-{number}.xcresult"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_has_to_repeat_its_failure_after_each_clean_run() {
        let failed = || Ended::Failed("issue".into(), None);
        let check = |attempts: Vec<Ended>| {
            let mut steps = attempts.into_iter().enumerate();
            let confirmed = confirms_failure(7, |number| {
                let (i, outcome) = steps.next().unwrap();
                assert_eq!(number, if i % 2 == 0 { NONE } else { 7 });
                outcome
            });
            assert_eq!(steps.len(), 0);
            confirmed
        };
        assert!(check(vec![
            Ended::Passed,
            failed(),
            Ended::Passed,
            failed()
        ]));
        assert!(!check(vec![failed()]));
        assert!(!check(vec![Ended::Passed, Ended::Passed]));
        assert!(!check(vec![Ended::Passed, Ended::Short]));
        assert!(!check(vec![
            Ended::Passed,
            failed(),
            Ended::Passed,
            Ended::Late("busy".into(), None)
        ]));
    }

    #[test]
    fn a_note_says_what_a_bundle_ran_in() {
        let hosted = Host::of(
            "/p/Shop.app/Contents/MacOS/Shop\n\t\t\n/home\n/p/Shop.app/Contents/PlugIns/Shop-Tests.xctest/Contents/MacOS/Shop-Tests\n",
        );
        let hosted = hosted.unwrap();
        assert_eq!(hosted.app.as_deref(), Some(Path::new("/p/Shop.app")));
        assert_eq!((hosted.device.as_ref(), hosted.is_alone()), (None, true));
        assert_eq!(hosted.module(), "Shop_Tests");
        let alone = Host::of("/x/xctest\n\t\t\n/\n/p/LogTests.xctest/Contents/MacOS/LogTests\n");
        assert!(!alone.unwrap().is_alone());
        let phone = Host::of("/x/xctest\nA1\tiPhone 17\t26.5\n/\n/p/LogTests.xctest/LogTests\n");
        assert_eq!(phone.unwrap().device.unwrap()[1], "iPhone 17");
        assert_eq!(Host::of("/x/xctest\n\t\t\n/\n"), None);
    }

    #[test]
    fn a_copy_of_a_simulator_leads_to_the_simulator() {
        let told = serde_json::json!({ "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-18-0": [{ "name": "iPhone 17", "udid": "OLD" }],
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [{ "name": "iPhone 17", "udid": "NEW" }],
        }});
        let of = |number: &str, name: &str, system: &str| {
            original(&told, &[number.into(), name.into(), system.into()])
        };
        assert_eq!(of("OLD", "iPhone 17", "18.0").as_deref(), Some("OLD"));
        assert_eq!(
            of("GONE", "Clone 2 of iPhone 17", "26.5").as_deref(),
            Some("NEW")
        );
        assert_eq!(of("GONE", "Clone 1 of iPad", "26.5"), None);
    }

    #[test]
    fn each_line_of_a_plan_is_answered() {
        let told = "7\tbegin\n7\tkilled\tA.B/c\n8\tbegin\n8\tpassed\t\n9\tbegin\n9\tfailed\tA.B/d\n1\tbegin\n1\tlate\n2\tbegin\n2\tunclear\t\n3\tbegin\n";
        let said = answers(told).into_iter();
        let said = said.filter(|answer| *answer != Answer::Begun);
        let expected = [
            Answer::Killed("A.B/c".into()),
            Answer::Passed,
            Answer::Failed("A.B/d".into()),
            Answer::Late,
            Answer::Unclear,
        ];
        assert_eq!(said.collect::<Vec<_>>(), expected);
        let line = Line {
            number: 7,
            limit: Duration::from_millis(1500),
            is_xctest: true,
            names: vec!["A.B/c".into(), "A.B/d".into()],
        };
        assert_eq!(line.to_string(), "7\t1.5\tx\tA.B/c\tA.B/d\n");
    }

    #[test]
    fn a_command_that_runs_again_has_its_results_elsewhere() {
        let words = ["test", "-resultBundlePath", "/a", "-quiet"].map(OsString::from);
        let again = once_more(&words, Path::new("/b"));
        assert_eq!(again, ["test", "-resultBundlePath", "/b", "-quiet"]);
        assert_eq!(once_more(&words[..1], Path::new("/b")), ["test"]);
    }
}
