//! Reading what C and C++ programs wrote: which test reached what.
//!
//! Every process leaves two files. One is its memory of the numbers written
//! since its last record, which a process that is killed leaves as it was. The
//! other is its records, each with the numbers since the one before: that it
//! started and as what, that a test of a framework began or ended, that it
//! ended itself (`runtime/cpp/scv_rt.h`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::cpp_manifest::Measured;
use crate::fault_fs as fs;
use crate::owned_evidence::{
    ARM_TAKEN, OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, PackedVector, ended,
    exact_per_test, owned_attribution_limitations,
};

/// What ran outside a program's tests is called, after the program's name.
const OUTSIDE: &str = "#<outside every test>";

/// The runners by the numbers the hooks report as, then ctest's own tests and
/// programs that no test framework or ctest names.
const RUNNERS: [&str; 6] = [
    "program",
    "googletest",
    "catch2",
    "doctest",
    "unity",
    "ctest",
];
const CTEST: usize = 5;

/// How the test frameworks of C and C++ attribute what they record.
pub fn cpp_declaration() -> FrontendRunDeclaration {
    let runner = |name: &&str| {
        let mut limitations = owned_attribution_limitations(name);
        if matches!(*name, "program" | "ctest") {
            limitations.push(FrontendLimitation {
                id: format!("{name}-whole-program"),
                scopes: vec![FrontendLimitationScope::Test],
                reason: "a program without a test framework Supercov knows is one test: which of its own checks reached what is not told apart".into(),
            });
        }
        FrontendRunnerDeclaration {
            runner: (*name).into(),
            execution_model: ExecutionModel::SerialInProcess,
            attribution: exact_per_test(),
            limitations,
        }
    };
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-cpp".into(),
        frontend_version: "cpp-owned-v1".into(),
        language: "cpp".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: RUNNERS.iter().map(runner).collect(),
        structural_limitations: Vec::new(),
    }
}

/// What a C or C++ run's numbers mean.
pub fn cpp_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "cpp".into(),
        variant: "cpp-owned-probes-v1".into(),
        name: "supercov-cpp-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the C and C++ sources the run's build compiled was observed; explicit manifest limitations identify unmeasured surfaces.".into(),
        measured: vec![
            "owned C and C++ statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for GoogleTest, Catch2, doctest, Unity and tests of ctest".into(),
        ],
        not_measured: vec![
            "files and parts of files that no compiler of the run read, copies of other projects, and what a macro stands for".into(),
            "which instances of a template ran".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// A test a framework told of.
#[derive(Debug, Default)]
struct Test {
    name: String,
    file: String,
    /// Empty where its process ended with it.
    status: String,
    began: u64,
    ended: u64,
    reached: BTreeSet<u32>,
}

#[derive(Debug, Default)]
pub(crate) struct Process {
    pid: u64,
    parent: u64,
    directory: PathBuf,
    arguments: Vec<String>,
    /// The command lines of what started it, the nearest first.
    ancestors: Vec<Vec<String>>,
    began: u64,
    ended: u64,
    /// Whether it wrote that it ended.
    finished: bool,
    /// What with, where it is known.
    exit: Option<i32>,
    framework: usize,
    tests: Vec<Test>,
    rest: BTreeSet<u32>,
}

struct Record<'a> {
    kind: u32,
    framework: u32,
    ended: u64,
    name: &'a [u8],
    numbers: &'a [u8],
}

/// The records of a log, up to one its process did not finish.
fn records(bytes: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let (head, after) = rest.split_first_chunk::<32>()?;
        let word = |index: usize| {
            let word = head[index * 4..].first_chunk::<4>();
            u32::from_le_bytes(*word.expect("eight words"))
        };
        let wide = |index: usize| u64::from(word(index)) | u64::from(word(index + 1)) << 32;
        let (name, after) = after.split_at_checked(word(1) as usize)?;
        let (numbers, after) = after.split_at_checked(word(2) as usize * 4)?;
        rest = after;
        Some(Record {
            kind: word(0),
            framework: word(3),
            ended: wide(6),
            name,
            numbers,
        })
    })
}

/// Text as a report can hold it, whose names have no line breaks in them.
fn legible(text: &[u8]) -> String {
    let mut written = String::with_capacity(text.len());
    for character in String::from_utf8_lossy(text).chars() {
        if character.is_control() {
            written.extend(character.escape_default());
        } else {
            written.push(character);
        }
    }
    written
}

/// What a process recorded: `memory` is what it wrote since its last record.
fn process(pid: u64, log: &[u8], memory: &[u8]) -> Process {
    let mut process = Process {
        pid,
        ..Process::default()
    };
    let mut running = None::<Test>;
    for record in records(log) {
        let numbers = record.numbers.as_chunks::<4>().0.iter();
        let numbers = numbers.map(|number| u32::from_le_bytes(*number));
        process.framework = (record.framework as usize).min(CTEST - 1);
        process.ended = record.ended;
        match record.kind {
            0 => {
                let text = String::from_utf8_lossy(record.name);
                let (parent, directory) = text.split_once(' ').unwrap_or_default();
                process.parent = parent.parse().unwrap_or_default();
                process.directory = PathBuf::from(directory);
                process.began = record.ended;
            }
            1 => {
                let argument = String::from_utf8_lossy(record.name).into_owned();
                process.arguments.push(argument);
            }
            2 => {
                let words = record.name.split(|byte| *byte == 0);
                let words = words.map(|word| String::from_utf8_lossy(word).into_owned());
                let mut words = words.collect::<Vec<_>>();
                if words.last().is_some_and(String::is_empty) {
                    words.pop();
                }
                process.ancestors.push(words);
            }
            4 => {
                let text = record.name.iter().position(|byte| *byte == b'\n');
                let (file, name) = record.name.split_at(text.unwrap_or_default());
                running = Some(Test {
                    name: legible(name.strip_prefix(b"\n").unwrap_or(name)),
                    file: String::from_utf8_lossy(file).replace('\\', "/"),
                    began: record.ended,
                    ..Test::default()
                });
            }
            5 => {
                let mut test = running.take().unwrap_or_default();
                test.status = match record.name {
                    b"p" => "passed",
                    b"s" => "skipped",
                    _ => "failed",
                }
                .to_owned();
                test.ended = record.ended;
                test.reached.extend(numbers);
                process.tests.push(test);
                continue;
            }
            6 => {
                process.finished = true;
                process.exit = String::from_utf8_lossy(record.name).parse().ok();
            }
            _ => {}
        }
        let reached = match &mut running {
            // It began after what this record holds.
            Some(test) if record.kind != 4 => &mut test.reached,
            _ => &mut process.rest,
        };
        reached.extend(numbers);
    }
    let left = memory.iter().enumerate().filter(|(_, byte)| **byte != 0);
    let left = left.map(|(number, _)| number as u32).collect::<Vec<_>>();
    match running {
        Some(mut test) => {
            test.reached.extend(left);
            test.ended = u64::MAX;
            process.tests.push(test);
        }
        None => process.rest.extend(left),
    }
    process
}

/// Reads what the processes of a run wrote in `directory`.
pub(crate) fn read_processes(directory: &Path) -> Result<Vec<Process>, String> {
    let unreadable = |error: std::io::Error| format!("{}: {error}", directory.display());
    // fault-site: cpp-evidence.read-dir
    let entries = fs::read_dir(directory)
        .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        .map_err(unreadable)?;
    let logs = entries.into_iter().map(|entry| entry.path());
    let logs = logs.filter(|path| path.extension().is_some_and(|ending| ending == "l"));
    let logs = logs.collect::<Vec<_>>();
    let read = crate::threads::parallel_map(&logs, |path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let pid = name.split('-').next().unwrap_or_default();
        // fault-site: cpp-evidence.read-log
        let log = fs::read(path)?;
        // fault-site: cpp-evidence.read-memory
        let memory = fs::read(path.with_extension("m"))?;
        Ok(process(pid.parse().unwrap_or_default(), &log, &memory))
    });
    let read = read.into_iter().collect::<std::io::Result<Vec<_>>>();
    let mut processes = read.map_err(unreadable)?;
    processes.sort_by_key(|process| (process.began, process.pid));
    Ok(processes)
}

/// Every number any of `processes` wrote.
pub(crate) fn everything(processes: &[Process]) -> BTreeSet<u32> {
    let tests = processes.iter().flat_map(|process| &process.tests);
    let tests = tests.flat_map(|test| &test.reached);
    let rest = processes.iter().flat_map(|process| &process.rest);
    tests.chain(rest).copied().collect()
}

/// A test ctest ran, by its `LastTest.log`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) command: Vec<String>,
    pub(crate) directory: PathBuf,
    pub(crate) status: String,
    pub(crate) milliseconds: Option<u64>,
}

/// The words of a command as ctest writes it: each in quotes.
fn quoted(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = text.trim();
    while let Some(word) = rest.strip_prefix('"') {
        let (word, after) = word.split_once("\" \"").map_or_else(
            || (word.strip_suffix('"').unwrap_or(word), None),
            |(word, after)| (word, Some(after)),
        );
        words.push(word.to_owned());
        let Some(after) = after else {
            break;
        };
        // The quote that was split at began the next.
        rest = &rest[rest.len() - after.len() - 1..];
    }
    words
}

/// The tests in the text of a `LastTest.log`.
pub(crate) fn listed(text: &str) -> Vec<Listed> {
    let mut tests = Vec::<Listed>::new();
    // What a test printed may look like anything.
    let mut printed = false;
    for line in text.lines() {
        if printed {
            printed = line != "<end of output>";
            continue;
        }
        if let Some((_, name)) = line.split_once(" Test: ")
            && line.starts_with(|first: char| first.is_ascii_digit())
        {
            tests.push(Listed {
                name: name.to_owned(),
                status: "failed".into(),
                ..Listed::default()
            });
            continue;
        }
        let Some(test) = tests.last_mut() else {
            continue;
        };
        if let Some(command) = line.strip_prefix("Command: ") {
            test.command = quoted(command);
        } else if let Some(directory) = line.strip_prefix("Directory: ") {
            test.directory = PathBuf::from(directory);
        } else if let Some(time) = line.strip_prefix("Test time =") {
            let seconds = time.trim().trim_end_matches("sec").trim().parse::<f64>();
            test.milliseconds = seconds
                .ok()
                .map(|seconds| (seconds * 1000.0).round() as u64);
        } else if line == "Output:" {
            printed = true;
        } else if line.starts_with("Test Passed.") {
            test.status = "passed".into();
        } else if line.starts_with("Test Skipped.") || line.starts_with("Test Not Run") {
            test.status = "skipped".into();
        }
    }
    tests
}

/// What the run has to say of a test, or of what ran outside each.
#[derive(Debug, Default)]
struct Entry {
    file: Option<String>,
    runner: usize,
    setup: bool,
    status: String,
    milliseconds: Option<u64>,
    reached: BTreeSet<u32>,
}

impl Entry {
    /// Another time it ran, or another process of it.
    fn again(&mut self, other: Self) {
        self.reached.extend(other.reached);
        if ended(&other.status) > ended(&self.status) {
            self.status = other.status;
        }
        self.milliseconds = self.milliseconds.max(other.milliseconds);
        self.file = self.file.take().or(other.file);
    }
}

/// Where a run was, to call what it ran by names of the project's.
pub(crate) struct Naming<'a> {
    pub(crate) workspace: &'a Path,
    /// The directories builds are in, relative to it.
    pub(crate) builds: &'a [String],
    /// The project's tests.
    pub(crate) tests: &'a [String],
}

impl Naming<'_> {
    /// `path` in the project, and in its build if it is in one.
    fn local(&self, path: &Path) -> Option<String> {
        let path = crate::workspace::lexical_normalize(path)?;
        let local = path.strip_prefix(self.workspace).ok()?;
        let builds = self.builds.iter().filter(|build| !build.is_empty());
        let mut inside = builds.filter_map(|build| local.strip_prefix(build).ok());
        let local = inside.next().unwrap_or(local);
        Some(local.to_string_lossy().replace('\\', "/"))
    }

    fn program(&self, process: &Process) -> String {
        let program = process.arguments.first().map_or("", String::as_str);
        let local = self.local(&process.directory.join(program));
        local.unwrap_or_else(|| {
            let name = Path::new(program).file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        })
    }

    /// The program and its arguments, with paths as the project has them.
    fn command(&self, process: &Process) -> String {
        let mut words = vec![self.program(process)];
        let given = process.arguments.iter().skip(1).map(|argument| {
            let path = Path::new(argument);
            let local = path.is_absolute().then(|| self.local(path)).flatten();
            legible(local.unwrap_or_else(|| argument.clone()).as_bytes())
        });
        words.extend(given);
        words.join(" ")
    }

    /// A test's file, which a compiler may have been given by a path from
    /// where it ran.
    fn file(&self, path: &str) -> Option<String> {
        if Path::new(path).is_absolute() {
            return self.local(Path::new(path));
        }
        let path = path.trim_start_matches("./").trim_start_matches("../");
        let same = |file: &&String| {
            file.strip_suffix(path)
                .is_some_and(|before| before.is_empty() || before.ends_with('/'))
        };
        self.tests.iter().find(same).cloned()
    }
}

/// The process that started each, by its place among `processes`, which are
/// in the order they started in.
fn parents(processes: &[Process]) -> Vec<Option<usize>> {
    let mut latest = BTreeMap::<u64, usize>::new();
    let mut parents = Vec::with_capacity(processes.len());
    for (index, process) in processes.iter().enumerate() {
        // A program that became another left no word that it ended.
        let before = latest.get(&process.pid).copied();
        let before = before.filter(|before| !processes[*before].finished);
        let parent = latest.get(&process.parent).copied();
        // A number that is given out again is another process's.
        let parent = parent.filter(|parent| {
            let parent: &Process = &processes[*parent];
            !parent.finished || parent.ended >= process.began
        });
        parents.push(before.or(parent));
        latest.insert(process.pid, index);
    }
    parents
}

pub(crate) struct CppRecorded {
    pub(crate) evidence: OwnedEvidence,
    pub(crate) outcomes: Vec<OwnedTestOutcome>,
}

/// Credits each test with what it reached: `listed` are the tests ctest ran,
/// and `exit_code` is how the command ended.
pub(crate) fn credit(
    mut processes: Vec<Process>,
    listed: Vec<Listed>,
    naming: &Naming,
    measured: &Measured,
    exit_code: i32,
) -> CppRecorded {
    // What a process did for a test of the one that started it is that
    // test's, and so are the tests of its own.
    let parents = parents(&processes);
    for index in (0..processes.len()).rev() {
        let Some(parent) = parents[index] else {
            continue;
        };
        let child = std::mem::take(&mut processes[index]);
        let reached = child.tests.into_iter().flat_map(|test| test.reached);
        let reached = reached.chain(child.rest);
        let parent = &mut processes[parent];
        let mut tests = parent.tests.iter_mut();
        let during = tests.find(|test| test.began <= child.began && child.began <= test.ended);
        let into = during.map_or(&mut parent.rest, |test| &mut test.reached);
        into.extend(reached);
    }
    let roots = processes.into_iter().zip(&parents);
    let roots = roots.filter(|(_, parent)| parent.is_none());
    let roots = roots.map(|(process, _)| process).collect::<Vec<_>>();
    let mut entries = BTreeMap::<(String, String), Entry>::new();
    let mut add = |package: &str, name: String, entry: Entry| {
        let key = (package.to_owned(), name);
        match entries.get_mut(&key) {
            Some(first) => first.again(entry),
            None => drop(entries.insert(key, entry)),
        }
    };
    let mut told = vec![false; listed.len()];
    let last = roots.iter().map(|process| process.began).max();
    let runs = |test: &Listed, words: &[String]| words == test.command.as_slice();
    for process in roots {
        let own = listed
            .iter()
            .position(|test| runs(test, &process.arguments) && test.directory == process.directory);
        let own = own.or_else(|| {
            listed.iter().position(|test| {
                let mut ancestors = process.ancestors.iter();
                ancestors.any(|words| runs(test, words)) || runs(test, &process.arguments)
            })
        });
        if let Some(own) = own.filter(|_| process.framework > 0) {
            // Its own tests say more than ctest does of all of them.
            told[own] = true;
        }
        if process.framework > 0 {
            let program = naming.program(&process);
            for test in process.tests {
                let crashed = test.status.is_empty();
                let time = test.ended.saturating_sub(test.began) / 1_000_000;
                let entry = Entry {
                    file: naming.file(&test.file),
                    runner: process.framework,
                    setup: false,
                    status: if crashed {
                        "failed".into()
                    } else {
                        test.status
                    },
                    milliseconds: (!crashed).then_some(time),
                    reached: test.reached,
                };
                add(&program, test.name, entry);
            }
            if !process.rest.is_empty() {
                let entry = Entry {
                    runner: process.framework,
                    setup: true,
                    status: "passed".into(),
                    reached: process.rest,
                    ..Entry::default()
                };
                add(&program, format!("{program}{OUTSIDE}"), entry);
            }
            continue;
        }
        if let Some(own) = own {
            told[own] = true;
            let test = &listed[own];
            let entry = Entry {
                runner: CTEST,
                status: test.status.clone(),
                milliseconds: test.milliseconds,
                reached: process.rest,
                ..Entry::default()
            };
            add(".", test.name.clone(), entry);
            continue;
        }
        let command = naming.command(&process);
        // The command built something too, and the build ran it.
        if !listed.is_empty() {
            let entry = Entry {
                setup: true,
                status: "passed".into(),
                reached: process.rest,
                ..Entry::default()
            };
            add(".", format!("{command}{OUTSIDE}"), entry);
            continue;
        }
        // Where the C library does not say how a program ended, it is the last
        // that makes a build stop.
        let ended_well = match process.exit {
            _ if exit_code == 0 => true,
            Some(exit) => exit == 0,
            None => process.finished && Some(process.began) != last,
        };
        let entry = Entry {
            status: if ended_well { "passed" } else { "failed" }.into(),
            milliseconds: Some(process.ended.saturating_sub(process.began) / 1_000_000),
            reached: process.rest,
            ..Entry::default()
        };
        add(".", command, entry);
    }
    for (test, told) in listed.into_iter().zip(told) {
        if !told {
            let entry = Entry {
                runner: CTEST,
                status: test.status,
                milliseconds: test.milliseconds,
                ..Entry::default()
            };
            add(".", test.name, entry);
        }
    }
    let (tests, outcomes) = entries
        .into_iter()
        .map(|((package, name), entry)| written(package, name, entry, measured))
        .unzip();
    CppRecorded {
        evidence: OwnedEvidence {
            global: Vec::new(),
            tests,
            widths: measured.widths.clone(),
            decision_vectors: Vec::new(),
        },
        outcomes,
    }
}

fn written(
    package: String,
    name: String,
    entry: Entry,
    measured: &Measured,
) -> (OwnedTestEvidence, OwnedTestOutcome) {
    let mut probes = BTreeMap::new();
    let mut vectors = Vec::new();
    for number in &entry.reached {
        for probe in measured.proven.get(number).into_iter().flatten() {
            probes.insert(*probe, ARM_TAKEN);
        }
        if let Some((decision, key)) = measured.ways.get(number) {
            vectors.push(PackedVector {
                decision: *decision,
                key: *key,
            });
        }
    }
    let runner = RUNNERS[entry.runner].to_owned();
    let outcome = OwnedTestOutcome {
        name: name.clone(),
        package: package.clone(),
        file: entry.file,
        status: entry.status.clone(),
        runner: runner.clone(),
        attributed: true,
        setup: entry.setup,
    };
    let test = OwnedTestEvidence {
        name,
        package,
        status: entry.status,
        duration_ms: entry.milliseconds,
        runner,
        tags: Vec::new(),
        unattributed: false,
        probes,
        vectors,
    };
    (test, outcome)
}

/// Says what kind each test is of, by its directory.
pub(crate) fn name_kinds(results: &mut [RawTestResult]) {
    for result in results {
        let kind = crate::test_kind::from_path_where(result.test_file.as_deref(), &[]);
        result.provenance.kind = kind.into();
    }
}
