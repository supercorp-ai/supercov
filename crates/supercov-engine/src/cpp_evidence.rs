//! Reading what C and C++ programs wrote: which test reached what.
//!
//! Every process leaves two files. One is its memory of the numbers written
//! since its last record, which a process that is killed leaves as it was. The
//! other is its records, each with the numbers since the one before: that it
//! started and as what, that a test of a framework began or ended, that it
//! ended itself (`runtime/cpp/scv_rt.h`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::cpp_manifest::Measured;
use crate::cpp_msvc::{command_line, letters};
use crate::cpp_streams::Pipes;
use crate::fault_fs as fs;
use crate::owned_evidence::{
    ARM_TAKEN, OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, PackedVector, ended,
    exact_per_test, owned_attribution_limitations,
};

/// What ran outside a program's tests is called, after the program's name.
const OUTSIDE: &str = "#<outside every test>";

/// Earlier builds could run a program linked without the requested probes
/// or mutation switches. Neither its measurements nor its verdicts can be
/// reused, even on an unchanged checkout.
pub(crate) const CPP_FRONTEND_VERSION: &str = "cpp-owned-v2";

/// The runners by the numbers the hooks report as, 0 for programs that nothing
/// names a test of, then what names a program or a script as one test.
const RUNNERS: [&str; 9] = [
    "program",
    "googletest",
    "catch2",
    "doctest",
    "unity",
    "boost-test",
    "cpputest",
    "ctest",
    "automake",
];
const CTEST: usize = 7;
const AUTOMAKE: usize = 8;

/// How the test frameworks of C and C++ attribute what they record.
pub fn cpp_declaration() -> FrontendRunDeclaration {
    let runner = |name: &&str| {
        let mut limitations = owned_attribution_limitations(name);
        if matches!(*name, "program" | "ctest" | "automake") {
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
        frontend_version: CPP_FRONTEND_VERSION.into(),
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
            "exact per-test attribution for GoogleTest, Catch2, doctest, Boost.Test, CppUTest, Unity and tests of ctest".into(),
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

/// The numbers that were reached. A process writes them in order, a list for
/// each test, so they stay lists, and what is put to one is sorted into it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Reached(Vec<u32>);

impl Reached {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn iter(&self) -> std::slice::Iter<'_, u32> {
        self.0.iter()
    }
}

impl Extend<u32> for Reached {
    fn extend<I: IntoIterator<Item = u32>>(&mut self, more: I) {
        let before = self.0.len();
        self.0.extend(more);
        if self.0.len() > before && !self.0.is_sorted_by(|one, next| one < next) {
            self.0.sort_unstable();
            self.0.dedup();
        }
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
    reached: Reached,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Ancestor {
    words: Vec<String>,
    /// Where it runs, if that is known.
    directory: PathBuf,
}

#[derive(Debug, Default)]
pub(crate) struct Process {
    pid: u64,
    parent: u64,
    directory: PathBuf,
    arguments: Vec<String>,
    /// What started it, the nearest first.
    ancestors: Vec<Ancestor>,
    began: u64,
    ended: u64,
    /// Whether it wrote that it ended.
    finished: bool,
    /// What with, where it is known.
    exit: Option<i32>,
    framework: usize,
    tests: Vec<Test>,
    rest: Reached,
    /// The file its `main` is in.
    file: Option<String>,
    /// What it takes to run it again, where the run says so: its environment,
    /// and whether something else reads what it writes or writes what it
    /// reads.
    environment: Vec<String>,
    redirected: bool,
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
fn process(pid: u64, log: &[u8], memory: &[u8], pipes: &Pipes) -> Process {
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
                process.ancestors.push(Ancestor {
                    words,
                    directory: PathBuf::new(),
                });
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
            8 => {
                let words = record.name.split(|byte| *byte == 0);
                let words = words.filter(|word| !word.is_empty());
                let words = words.map(|word| String::from_utf8_lossy(word).into_owned());
                process.environment.extend(words);
            }
            9 => {
                let told = String::from_utf8_lossy(record.name);
                let of_the_command = told.len() < 2 || told[1..].starts_with("/dev/");
                process.redirected |= !of_the_command && !pipes.is_ours(&told);
            }
            10 => process.directory = PathBuf::from(letters(record.name)),
            13 => {
                if let Some(ancestor) = process.ancestors.last_mut() {
                    let directory = String::from_utf8_lossy(record.name);
                    ancestor.directory = PathBuf::from(&*directory);
                }
            }
            11 => process.arguments = command_line(&letters(record.name)),
            12 => {
                let letters = letters(record.name);
                // Windows keeps the directory of each drive as `=C:=C:\a`.
                let words = letters.split('\0').filter(|word| {
                    let named = word.find('=');
                    named.is_some_and(|at| at > 0)
                });
                process.environment.extend(words.map(str::to_owned));
            }
            7 => {
                let file = String::from_utf8_lossy(record.name).replace('\\', "/");
                process.file.get_or_insert(file);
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
pub(crate) fn read_processes(directory: &Path, pipes: &Pipes) -> Result<Vec<Process>, String> {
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
        Ok(process(
            pid.parse().unwrap_or_default(),
            &log,
            &memory,
            pipes,
        ))
    });
    let read = read.into_iter().collect::<std::io::Result<Vec<_>>>();
    let mut processes = read.map_err(unreadable)?;
    processes.sort_by_key(|process| (process.began, process.pid));
    Ok(processes)
}

/// Every number any of `processes` wrote.
pub(crate) fn everything(processes: &[Process]) -> BTreeSet<u32> {
    let tests = processes.iter().flat_map(|process| &process.tests);
    let tests = tests.flat_map(|test| test.reached.iter());
    let rest = processes.iter().flat_map(|process| process.rest.iter());
    // Most tests reach much of what others do, so each number is marked first.
    let mut pages = BTreeMap::<u32, Vec<bool>>::new();
    // What follows a number is most often in the same page.
    let mut numbers = tests.chain(rest).copied().peekable();
    while let Some(first) = numbers.next() {
        let page = pages.entry(first >> 16);
        let page = page.or_insert_with(|| vec![false; 1 << 16]);
        page[(first & 0xffff) as usize] = true;
        while let Some(number) = numbers.next_if(|number| number >> 16 == first >> 16) {
            page[(number & 0xffff) as usize] = true;
        }
    }
    let numbers = pages.iter().flat_map(|(page, marks)| {
        let marked = (0..).zip(marks).filter(|(_, marked)| **marked);
        marked.map(move |(number, _)| page << 16 | number)
    });
    numbers.collect()
}

/// A test ctest ran, by its `LastTest.log`, or Automake.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) command: Vec<String>,
    pub(crate) directory: PathBuf,
    pub(crate) told: Declared,
    pub(crate) status: String,
    pub(crate) milliseconds: Option<u64>,
    /// The directory ctest ran it from.
    pub(crate) build: PathBuf,
    /// What Automake ran it with.
    driver: Option<Ancestor>,
}

impl Listed {
    /// Whether this is what ran it, or what it ran.
    fn started(&self, ancestor: &Ancestor) -> bool {
        match &self.driver {
            Some(driver) => driver == ancestor,
            None => self.command == ancestor.words,
        }
    }

    /// Whether this process is the test itself. libtool has one of its own
    /// name for a program of the build.
    fn is(&self, process: &Process) -> bool {
        let name = |words: &[String]| {
            let name = Path::new(words.first().map_or("", String::as_str)).file_name();
            let name = name.unwrap_or_default().to_string_lossy();
            name.strip_prefix("lt-").unwrap_or(&name).to_owned()
        };
        self.command == process.arguments
            || self.driver.is_some() && name(&self.command) == name(&process.arguments)
    }
}

/// The tests Automake ran, by what its `test-driver` was told:
/// `--test-name t --log-file t.log --trs-file t.trs … -- ./t`.
pub(crate) fn of_automake(processes: &[Process], workspace: &Path) -> Vec<Listed> {
    let mut tests = Vec::<(u64, Listed)>::new();
    for process in processes {
        for ancestor in &process.ancestors {
            let named = |word: &String| Path::new(word).ends_with("test-driver");
            let Some(at) = ancestor.words.iter().position(named) else {
                continue;
            };
            let mut words = ancestor.words[at + 1..].iter();
            let mut told = BTreeMap::new();
            let mut command = Vec::new();
            while let Some(word) = words.next() {
                if word.starts_with("--") && word != "--" {
                    told.insert(word.as_str(), words.next().map_or("", String::as_str));
                } else {
                    command.extend((word != "--").then(|| word.clone()));
                    command.extend(words.by_ref().cloned());
                }
            }
            let of_it = |(_, test): &&mut (u64, Listed)| test.driver.as_ref() == Some(ancestor);
            if let Some((began, _)) = tests.iter_mut().find(of_it) {
                *began = process.began.min(*began);
                continue;
            }
            let (Some(name), Some(results)) = (told.get("--test-name"), told.get("--trs-file"))
            else {
                continue;
            };
            // As one of another directory may have the same.
            let directory = ancestor.directory.strip_prefix(workspace);
            let name = directory.unwrap_or(Path::new("")).join(name);
            let results = ancestor.directory.join(results);
            // fault-site: cpp-evidence.automake
            let said = fs::read_to_string(&results).unwrap_or_default();
            let ended = fs::metadata(&results).and_then(|metadata| metadata.modified());
            let ended = ended.ok().map(|ended| {
                let since = ended.duration_since(std::time::SystemTime::UNIX_EPOCH);
                since.unwrap_or_default().as_millis() as u64
            });
            let status = said
                .lines()
                .find_map(|line| line.strip_prefix(":test-result: "));
            let status = match status {
                Some("PASS" | "XFAIL") => "passed",
                Some("SKIP") => "skipped",
                _ => "failed",
            };
            let test = Listed {
                name: name.to_string_lossy().replace('\\', "/"),
                command,
                directory: ancestor.directory.clone(),
                status: status.into(),
                milliseconds: ended,
                driver: Some(ancestor.clone()),
                ..Listed::default()
            };
            tests.push((process.began, test));
        }
    }
    let tests = tests.into_iter().map(|(began, mut test)| {
        let took = |ended: u64| ended.saturating_sub(began / 1_000_000);
        test.milliseconds = test.milliseconds.map(took);
        test
    });
    tests.collect()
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
            #[cfg(windows)]
            if let Some(program) = test.command.first_mut() {
                *program = program.replace('\\', "/");
            }
        } else if let Some(directory) = line.strip_prefix("Directory: ") {
            test.directory = PathBuf::from(directory);
        } else if let Some(time) = line.strip_prefix("Test time =") {
            let seconds = time.trim().trim_end_matches("sec").trim().parse::<f64>();
            test.milliseconds = seconds
                .ok()
                .map(|seconds| (seconds * 1000.0).round() as u64);
        } else if line == "Output:" {
            printed = true;
        } else if line == "Test Passed." || line == "Test Pass Reason:" {
            // It says so of one it did not run too, which has no command.
            let ran = test
                .command
                .first()
                .is_some_and(|program| !program.is_empty());
            test.status = if ran { "passed" } else { "skipped" }.into();
        } else if line.starts_with("Skip regular expression found") {
            test.status = "skipped".into();
        }
    }
    tests
}

/// The name of the test a line of a `CTestTestfile.cmake` is of, and the
/// properties it gives that.
fn properties(line: &str) -> Option<(String, &str)> {
    let rest = line.strip_prefix("set_tests_properties(")?;
    let (name, rest) = rest.split_once(" PROPERTIES ")?;
    // `[=[a name]=]`, or as it is.
    let name = name.trim_start_matches(['[', '=']);
    let name = name.trim_end_matches([']', '=']).trim_matches('"');
    Some((name.to_owned(), rest))
}

/// Properties of ctest's by which a program that exits well may have failed.
const JUDGING: [&str; 5] = [
    "FAIL_REGULAR_EXPRESSION",
    "PASS_REGULAR_EXPRESSION",
    "SKIP_REGULAR_EXPRESSION",
    "SKIP_RETURN_CODE",
    "WILL_FAIL",
];

/// What a `CTestTestfile.cmake` says of a test.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Declared {
    /// The build file it is declared in.
    pub(crate) file: Option<PathBuf>,
    /// The exit code that says it was skipped: ctest's log has it as passed.
    pub(crate) skipping: Option<i32>,
    /// Whether ctest has to say how it went.
    pub(crate) judged: bool,
}

/// The tests in the text of a `CTestTestfile.cmake` that it says more of.
pub(crate) fn declared(text: &str) -> BTreeMap<String, Declared> {
    let one = |line: &str| {
        let (name, rest) = properties(line)?;
        let of = |property: &str| Some(rest.split_once(property)?.1.split_once('"')?.0);
        let place = of("_BACKTRACE_TRIPLES \"").and_then(|place| Some(place.split_once(';')?.0));
        let told = Declared {
            file: place.map(PathBuf::from),
            skipping: of("SKIP_RETURN_CODE \"").and_then(|code| code.parse().ok()),
            judged: JUDGING.iter().any(|property| rest.contains(property)),
        };
        Some((name, told))
    };
    text.lines().filter_map(one).collect()
}

/// What the run has to say of a test, or of what ran outside each.
#[derive(Debug, Default)]
struct Entry {
    file: Option<String>,
    runner: usize,
    setup: bool,
    status: String,
    milliseconds: Option<u64>,
    reached: Reached,
}

impl Entry {
    /// Another time it ran, or another process of it.
    fn again(&mut self, other: Self) {
        self.reached.extend(other.reached.0);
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
    /// The project's files, its tests first.
    pub(crate) files: &'a [String],
    /// How many of them are tests.
    pub(crate) tests: usize,
}

impl Naming<'_> {
    /// `path` in the project, and in its build if it is in one.
    fn local(&self, path: &Path) -> Option<String> {
        let path = crate::workspace::lexical_normalize(path)?;
        // CMake names a directory as the shell does, by a link where it was
        // entered by one.
        let path = if path.starts_with(self.workspace) {
            path
        } else {
            crate::workspace::canonicalize_simplified(&path).ok()?
        };
        let local = path.strip_prefix(self.workspace).ok()?;
        let builds = self.builds.iter().filter(|build| !build.is_empty());
        let mut inside = builds.filter_map(|build| local.strip_prefix(build).ok());
        let local = inside.next().unwrap_or(local);
        Some(local.to_string_lossy().replace('\\', "/"))
    }

    fn program(&self, process: &Process) -> String {
        let program = process.arguments.first().map_or("", String::as_str);
        // What it is called everywhere else.
        let program = program.strip_suffix(".exe").unwrap_or(program);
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
            let local = path.has_root().then(|| self.local(path)).flatten();
            legible(local.unwrap_or_else(|| argument.clone()).as_bytes())
        });
        words.extend(given);
        words.join(" ")
    }

    /// A test's file, which a compiler may have been given by a path from
    /// where it ran.
    fn file(&self, path: &str) -> Option<String> {
        if Path::new(path).has_root() {
            return self.local(Path::new(path));
        }
        let path = path.trim_start_matches("./").trim_start_matches("../");
        let same = |file: &&String| {
            file.strip_suffix(path)
                .is_some_and(|before| before.is_empty() || before.ends_with('/'))
        };
        self.files.iter().find(same).cloned()
    }
}

impl Listed {
    fn runner(&self) -> usize {
        self.driver.as_ref().map_or(CTEST, |_| AUTOMAKE)
    }

    /// The file of its own: of the program it is, unless that is a part of
    /// the product, or where it is declared.
    fn file(&self, naming: &Naming, process: Option<&Process>) -> Option<String> {
        let program = process.and_then(|process| naming.file(process.file.as_ref()?));
        let declared = || naming.local(self.told.file.as_ref()?);
        let is_a_test = |file: &String| naming.files[..naming.tests].contains(file);
        program
            .clone()
            .filter(is_a_test)
            .or_else(declared)
            .or(program)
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
    /// The programs whose tests they are.
    pub(crate) programs: Vec<Program>,
}

/// What of a process's environment is not as `command` was given it: `NAME` for
/// one it has not. Only this is written down, as the rest may hold secrets.
pub(crate) fn changes(environment: &[String], command: &[(OsString, OsString)]) -> Vec<String> {
    let same = command.iter().map(|(name, value)| {
        let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
        (name.into_owned(), value.into_owned())
    });
    let mut given = same.collect::<BTreeMap<_, _>>();
    let mut out = Vec::new();
    for word in environment {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        if given.remove(name).as_deref() != Some(value) {
            out.push(word.clone());
        }
    }
    out.extend(given.into_keys());
    out
}

/// A program the command ran tests with, and what it takes to run it again.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Program {
    pub(crate) arguments: Vec<String>,
    pub(crate) directory: PathBuf,
    /// As `changes` has it, once it is kept.
    pub(crate) environment: Vec<String>,
    /// By the number its framework reports as.
    pub(crate) framework: usize,
    /// ctest's name for it and where ctest runs, where only ctest knows how
    /// it went.
    pub(crate) judged: Option<(String, PathBuf)>,
    pub(crate) redirected: bool,
    pub(crate) milliseconds: u64,
    /// When, in nanoseconds since 1970.
    pub(crate) began: u64,
    pub(crate) cases: Vec<Case>,
}

/// One of its tests.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Case {
    /// What the run calls it.
    pub(crate) id: String,
    /// What its framework does.
    pub(crate) name: String,
    pub(crate) microseconds: u64,
}

impl Program {
    fn of(process: &Process) -> Self {
        Self {
            arguments: process.arguments.clone(),
            directory: process.directory.clone(),
            environment: process.environment.clone(),
            framework: process.framework,
            judged: None,
            redirected: process.redirected,
            milliseconds: process.ended.saturating_sub(process.began) / 1_000_000,
            began: process.began,
            cases: Vec::new(),
        }
    }

    fn with(mut self, package: &str, name: &str, milliseconds: Option<u64>) -> Self {
        self.milliseconds = milliseconds.unwrap_or(self.milliseconds);
        self.cases.push(Case {
            id: format!("{package}::{name}"),
            name: name.to_owned(),
            microseconds: self.milliseconds * 1000,
        });
        self
    }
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
        let reached = child.tests.into_iter().flat_map(|test| test.reached.0);
        let reached = reached.chain(child.rest.0);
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
    // Most tests share their file with others.
    let mut files = BTreeMap::<String, Option<String>>::new();
    let mut programs = Vec::new();
    let mut again = BTreeSet::new();
    let last = roots.iter().map(|process| process.began).max();
    for process in roots {
        let own = listed
            .iter()
            .position(|test| test.is(&process) && test.directory == process.directory);
        let own = own.filter(|own| listed[*own].driver.is_none());
        let own = own.or_else(|| {
            listed.iter().position(|test| {
                let mut ancestors = process.ancestors.iter();
                ancestors.any(|ancestor| test.started(ancestor))
                    || test.driver.is_none() && test.is(&process)
            })
        });
        let own = own.or_else(|| only_wraps(&listed, &process));
        if let Some(own) = own.filter(|_| process.framework > 0) {
            // Its own tests say more than ctest does of all of them.
            told[own] = true;
        }
        if process.framework > 0 {
            let program = naming.program(&process);
            let mut ran = Program::of(&process);
            // ctest and Automake read what every test prints, to show it.
            ran.redirected &= !own.is_some_and(|own| listed[own].is(&process));
            let by_ctest = |own: &usize| listed[*own].driver.is_none();
            if let Some(own) = own.filter(by_ctest).filter(|_| ran.redirected) {
                // What reads it is a script that ctest runs.
                let test = &listed[own];
                ran.judged = Some((test.name.clone(), test.build.clone()));
            }
            for test in process.tests {
                ran.cases.push(Case {
                    id: format!("{program}::{}", test.name),
                    name: test.name.clone(),
                    microseconds: test.ended.saturating_sub(test.began).min(1 << 50) / 1000,
                });
                let crashed = test.status.is_empty();
                let time = test.ended.saturating_sub(test.began) / 1_000_000;
                let file = files.entry(test.file);
                let entry = Entry {
                    file: file.or_insert_with_key(|file| naming.file(file)).clone(),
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
            programs.push(ran);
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
            // A script may have run many, and what it wrote is its own.
            if again.insert(own) {
                programs.push(Program {
                    arguments: test.command.clone(),
                    directory: test.directory.clone(),
                    judged: test
                        .told
                        .judged
                        .then(|| (test.name.clone(), test.build.clone())),
                    redirected: false,
                    ..Program::of(&process).with(".", &test.name, test.milliseconds)
                });
            }
            let skipped = test.told.skipping.is_some() && test.told.skipping == process.exit;
            let entry = Entry {
                file: test.file(naming, Some(&process)),
                runner: test.runner(),
                status: if skipped {
                    "skipped".into()
                } else {
                    test.status.clone()
                },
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
        programs.push(Program::of(&process).with(".", &command, None));
        let entry = Entry {
            file: process.file.as_ref().and_then(|file| naming.file(file)),
            status: if ended_well { "passed" } else { "failed" }.into(),
            milliseconds: Some(process.ended.saturating_sub(process.began) / 1_000_000),
            reached: process.rest,
            ..Entry::default()
        };
        add(".", command, entry);
    }
    for (test, told) in listed.into_iter().zip(told) {
        if !told {
            if test.status == "passed" {
                // Which program is this test's is not known, so a mutant that
                // no test is known to reach may be one it reaches.
                let judged = test.told.judged;
                let program = Program {
                    arguments: test.command.clone(),
                    directory: test.directory.clone(),
                    judged: judged.then(|| (test.name.clone(), test.build.clone())),
                    milliseconds: test.milliseconds.unwrap_or(0),
                    ..Program::default()
                };
                programs.push(program.with(".", &test.name, test.milliseconds));
            }
            let entry = Entry {
                file: test.file(naming, None),
                runner: test.runner(),
                status: test.status,
                milliseconds: test.milliseconds,
                ..Entry::default()
            };
            add(".", test.name, entry);
        }
    }
    let entries = entries.iter().collect::<Vec<_>>();
    let written =
        crate::threads::parallel_map(&entries, |(key, entry)| written(key, entry, measured));
    let (tests, outcomes) = written.into_iter().unzip();
    CppRecorded {
        evidence: OwnedEvidence {
            global: Vec::new(),
            tests,
            widths: measured.widths.clone(),
            decision_vectors: Vec::new(),
        },
        outcomes,
        programs,
    }
}

/// The one test whose command ends in the command of this process, or of one
/// that started it: `env NAME=value program`, or a script that becomes what it
/// is given.
fn only_wraps(listed: &[Listed], process: &Process) -> Option<usize> {
    let wraps = |test: &Listed| {
        if test.driver.is_some() {
            return false;
        }
        let above = process.ancestors.iter().map(|ancestor| &ancestor.words);
        let mut words = above.chain([&process.arguments]);
        words.any(|words| !words.is_empty() && test.command.ends_with(words))
    };
    let mut found = (0..listed.len()).filter(|at| wraps(&listed[*at]));
    found.next().filter(|_| found.next().is_none())
}

fn written(
    (package, name): &(String, String),
    entry: &Entry,
    measured: &Measured,
) -> (OwnedTestEvidence, OwnedTestOutcome) {
    let reached = entry.reached.iter();
    let proven = reached
        .clone()
        .filter_map(|number| measured.proven.get(number));
    let mut probes = crate::hits::Marks::new(measured.probes.len());
    proven.flatten().for_each(|probe| probes.mark(*probe));
    let probes = probes.ordered().into_iter();
    let probes = probes.map(|probe| (probe, ARM_TAKEN)).collect();
    let ways = reached.filter_map(|number| measured.ways.get(number));
    let vectors = ways.map(|&(decision, key)| PackedVector { decision, key });
    let vectors = vectors.collect();
    let runner = RUNNERS[entry.runner].to_owned();
    let outcome = OwnedTestOutcome {
        name: name.clone(),
        package: package.clone(),
        file: entry.file.clone(),
        status: entry.status.clone(),
        runner: runner.clone(),
        attributed: true,
        setup: entry.setup,
    };
    let test = OwnedTestEvidence {
        name: name.clone(),
        package: package.clone(),
        status: entry.status.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u64, log: &[u8], memory: &[u8]) -> Process {
        super::process(pid, log, memory, &Pipes::default())
    }

    #[test]
    fn what_is_reached_twice_or_out_of_order_is_kept_once_in_order() {
        let mut reached = Reached::default();
        reached.extend([2, 5]);
        reached.extend([5, 9]);
        reached.extend([1, 9]);
        reached.extend([]);
        assert_eq!(reached, Reached(vec![1, 2, 5, 9]));
    }

    fn record(kind: u32, framework: u32, at: u64, name: &str, numbers: &[u32]) -> Vec<u8> {
        let mut head = vec![kind, name.len() as u32, numbers.len() as u32, framework];
        head.extend([0, 0, at as u32, (at >> 32) as u32]);
        let head = head.into_iter().flat_map(u32::to_le_bytes);
        let numbers = numbers.iter().flat_map(|number| number.to_le_bytes());
        head.chain(name.bytes()).chain(numbers).collect()
    }

    fn started(parent: u32, at: u64, arguments: &[&str]) -> Vec<u8> {
        let mut log = record(0, 0, at, &format!("{parent} /w/build"), &[]);
        for argument in arguments {
            log.extend(record(1, 0, at, argument, &[]));
        }
        log
    }

    /// Each number proves a probe of the same number.
    fn measured() -> Measured {
        let probe = |id: u64| crate::go_instrumenter::GoProbe {
            id,
            target: crate::go_instrumenter::GoProbeTarget::Statement { id: id.to_string() },
            at: 0,
            by: Vec::new(),
        };
        Measured {
            manifest: serde_json::from_value(
                serde_json::json!({"decisions": [], "points": [], "branches": [], "scope": null}),
            )
            .unwrap(),
            probes: (0..64).map(|id| (id, probe(id))).collect(),
            widths: Vec::new(),
            proven: (0..64).map(|number| (number, vec![number])).collect(),
            ways: crate::interned::FastMap::default(),
            files: 1,
        }
    }

    /// `package/name status: numbers`, and `(setup)` where it is no test.
    fn credited(processes: Vec<Process>, tests: Vec<Listed>, exit: i32) -> Vec<String> {
        let builds = ["build".to_owned()];
        let files = ["tests/a_test.cc".to_owned()];
        let naming = Naming {
            workspace: Path::new("/w"),
            builds: &builds,
            files: &files,
            tests: 1,
        };
        let recorded = credit(processes, tests, &naming, &measured(), exit);
        let tests = recorded.evidence.tests.iter().zip(&recorded.outcomes);
        tests
            .map(|(test, outcome)| {
                let numbers = test.probes.keys().map(u32::to_string);
                format!(
                    "{}/{} {}{}: {}",
                    test.package,
                    test.name,
                    test.status,
                    if outcome.setup { " (setup)" } else { "" },
                    numbers.collect::<Vec<_>>().join(" ")
                )
            })
            .collect()
    }

    #[test]
    fn what_ran_in_a_test_is_that_test_s() {
        let mut log = started(1, 10, &["/w/build/all"]);
        log.extend(record(3, 1, 11, "A", &[1]));
        log.extend(record(4, 1, 12, "../tests/a_test.cc\nA.one", &[2]));
        log.extend(record(5, 1, 20, "p", &[3]));
        log.extend(record(4, 1, 21, "x.cc\nA.two", &[]));
        log.extend(record(5, 1, 30, "s", &[]));
        log.extend(record(4, 1, 31, "x.cc\nA.three", &[]));
        let whole = process(7, &log, &[0, 0, 0, 0, 1]);
        assert_eq!(whole.tests[0].file, "../tests/a_test.cc");
        assert_eq!(
            credited(vec![whole], Vec::new(), 1),
            [
                "all/A.one passed: 3",
                "all/A.three failed: 4",
                "all/A.two skipped: ",
                "all/all#<outside every test> passed (setup): 1 2",
            ]
        );
    }

    #[test]
    fn what_a_test_starts_is_the_test_s() {
        let mut log = started(1, 10, &["all"]);
        log.extend(record(4, 1, 12, "a.cc\nA.dies", &[]));
        log.extend(record(5, 1, 20, "p", &[3]));
        log.extend(record(6, 1, 30, "0", &[]));
        let parent = process(7, &log, &[]);
        // One that wrote no end was killed, and its memory is as it left it.
        let child = process(8, &started(7, 15, &["all"]), &[0, 1]);
        let mut late = started(7, 25, &["all"]);
        late.extend(record(6, 0, 26, "0", &[2]));
        // Another process was given the number of the first since.
        let mut other = started(7, 40, &["other"]);
        other.extend(record(6, 0, 41, "0", &[5]));
        let processes = vec![
            parent,
            child,
            process(9, &late, &[]),
            process(7, &other, &[]),
        ];
        assert_eq!(
            credited(processes, Vec::new(), 0),
            [
                "./other passed: 5",
                "all/A.dies passed: 1 3",
                "all/all#<outside every test> passed (setup): 2",
            ]
        );
    }

    /// Windows tells a program its command line whole, in UTF-16.
    #[test]
    fn a_program_of_windows_has_a_whole_command_line() {
        let wide = |text: &str| {
            let units = text.encode_utf16().flat_map(u16::to_le_bytes);
            String::from_utf8(units.collect()).unwrap()
        };
        let mut log = record(0, 0, 10, "1 ", &[]);
        log.extend(record(10, 0, 10, &wide("/w/build"), &[]));
        log.extend(record(11, 0, 10, &wide(r#""all.exe" "a b" c"#), &[]));
        let read = process(7, &log, &[0, 1]);
        assert_eq!(read.directory, Path::new("/w/build"));
        assert_eq!(read.arguments, ["all.exe", "a b", "c"]);
        assert_eq!(
            credited(vec![read], Vec::new(), 0),
            ["./all a b c passed: 1"]
        );
    }

    #[test]
    fn a_program_is_the_test_ctest_ran_it_as() {
        let text = concat!(
            "Start testing: Dec 27 01:19 EET\n",
            "1/3 Testing: one\n1/3 Test: one\nCommand: \"/w/build/all\" \"a b\"\n",
            "Directory: /w/build\n\"one\" start time: Dec 27 01:19 EET\nOutput:\n",
            "9/9 Test: printed\n<end of output>\nTest time =   0.25 sec\nTest Passed.\n",
            "2/3 Testing: two\n2/3 Test: two\nCommand: \"/bin/sh\" \"run.sh\"\n",
            "Directory: /w/build\nOutput:\n<end of output>\nTest time =   1.00 sec\nTest Failed.\n",
            "3/3 Testing: three\n3/3 Test: three\nCommand: \"\"\n",
            "Directory: /w/build\nOutput:\n<end of output>\nTest time =   0.00 sec\nTest Passed.\n",
        );
        let tests = listed(text);
        assert_eq!(tests.len(), 3);
        assert_eq!(tests[0].command, ["/w/build/all", "a b"]);
        assert_eq!(tests[0].milliseconds, Some(250));
        let one = process(7, &started(1, 10, &["/w/build/all", "a b"]), &[1]);
        let mut script = started(5, 20, &["./tool"]);
        script.extend(record(2, 0, 20, "/bin/sh\0run.sh\0", &[]));
        let two = process(8, &script, &[0, 1]);
        // What the command built with is no test.
        let generator = process(9, &started(1, 5, &["./generate"]), &[0, 0, 1]);
        assert_eq!(
            credited(vec![generator, one, two], tests, 8),
            [
                "./generate#<outside every test> passed (setup): 2",
                "./one passed: 0",
                "./three skipped: ",
                "./two failed: 1",
            ]
        );
    }

    #[test]
    fn a_test_may_only_wrap_its_program() {
        let test = |name: &str, command: &str| Listed {
            name: name.to_owned(),
            command: command.split(' ').map(str::to_owned).collect(),
            directory: "/w".into(),
            told: Declared::default(),
            status: "passed".into(),
            milliseconds: Some(5),
            build: "/w".into(),
            driver: None,
        };
        let tests = vec![
            test("run", "/bin/bash run.sh /w/all"),
            test("env", "/usr/bin/env A=b sh x.sh"),
            test("once", "/bin/x /w/many"),
            test("again", "/bin/y /w/many"),
        ];
        // `run.sh` became the program, and `env` the shell.
        let run = process(7, &started(1, 10, &["/w/all"]), &[1]);
        let mut script = started(5, 20, &["./tool"]);
        script.extend(record(2, 0, 20, "sh\0x.sh\0", &[]));
        let env = process(8, &script, &[0, 1]);
        let many = process(9, &started(1, 30, &["/w/many"]), &[0, 0, 1]);
        let naming = Naming {
            workspace: Path::new("/w"),
            builds: &[],
            files: &[],
            tests: 0,
        };
        let recorded = credit(vec![run, env, many], tests, &naming, &measured(), 0);
        let programs = recorded.programs.iter();
        let programs = programs.map(|program| {
            let seen = if program.began > 0 {
                "seen"
            } else {
                "not seen"
            };
            format!("{} {seen}", program.cases[0].name)
        });
        assert_eq!(
            programs.collect::<Vec<_>>(),
            ["run seen", "env seen", "once not seen", "again not seen"]
        );
    }

    #[test]
    fn only_what_the_command_was_not_given_is_kept() {
        let given = ["A=secret", "B=1", "C=2"].map(|word| {
            let (name, value) = word.split_once('=').unwrap();
            (name.into(), value.into())
        });
        let had = ["A=secret", "B=other", "D=4"].map(str::to_owned);
        assert_eq!(changes(&had, &given), ["B=other", "D=4", "C"]);
    }

    /// The words are ctest 3.29's own, for a test of each kind.
    #[test]
    fn what_ctest_makes_of_a_program_is_how_it_went() {
        let how = |why: &str| {
            let text = format!(
                "1/1 Test: t\nCommand: \"/w/t\"\nDirectory: /w\nOutput:\n<end of output>\nTest time =   0.01 sec\n{why}\n"
            );
            listed(&text)[0].status.clone()
        };
        assert_eq!(how("Test Passed."), "passed");
        assert_eq!(how("Test Failed."), "failed");
        let because = |how: &str, why: &str| format!("Test {how} Reason:\n{why} Regex=[yes]");
        let required = "Required regular expression";
        assert_eq!(
            how(&because("Pass", &format!("{required} found."))),
            "passed"
        );
        let missed = because("Fail", &format!("{required} not found."));
        assert_eq!(how(&missed), "failed");
        let skipped = because("Pass", "Skip regular expression found in output.");
        assert_eq!(how(&skipped), "skipped");
        let text = "set_tests_properties(t PROPERTIES  SKIP_RETURN_CODE \"77\" TIMEOUT \"6\")\n\
            set_tests_properties(u PROPERTIES  TIMEOUT \"6\")\n";
        let told = declared(text);
        assert_eq!(told["t"].skipping, Some(77));
        assert_eq!(told["u"], Declared::default());
        let ended = |exit: &str| {
            let mut log = started(1, 10, &["/w/t"]);
            log.extend(record(6, 0, 20, exit, &[]));
            let test = Listed {
                name: "t".into(),
                command: vec!["/w/t".into()],
                status: "passed".into(),
                told: told["t"].clone(),
                ..Listed::default()
            };
            credited(vec![process(1, &log, &[])], vec![test], 0)
        };
        assert_eq!(ended("77"), ["./t skipped: "]);
        assert_eq!(ended("0"), ["./t passed: "]);
    }

    #[test]
    fn a_test_s_file_is_its_program_s_or_where_it_is_declared() {
        let text = concat!(
            "# CMake generated\n",
            "add_test([=[one of]=] \"/w/build/all\")\n",
            "set_tests_properties([=[one of]=] PROPERTIES  TIMEOUT \"6\" ",
            "_BACKTRACE_TRIPLES \"/w/CMakeLists.txt;3;add_test;/w/CMakeLists.txt;0;\")\n",
            "set_tests_properties(two PROPERTIES  _BACKTRACE_TRIPLES \"/w/t/CMakeLists.txt;1;add_test;\")\n",
            "set_tests_properties(three PROPERTIES  TIMEOUT \"6\")\n",
        );
        let places = declared(text);
        assert_eq!(places.len(), 3);
        let files = ["tests/a_test.cc".to_owned(), "src/tool.c".to_owned()];
        let naming = Naming {
            workspace: Path::new("/w"),
            builds: &[],
            files: &files,
            tests: 1,
        };
        let of = |test: &str, program: &[u8]| {
            let mut log = started(1, 10, &["all"]);
            log.extend(record(7, 0, 10, std::str::from_utf8(program).unwrap(), &[]));
            let test = Listed {
                told: places.get(test).cloned().unwrap_or_default(),
                ..Listed::default()
            };
            test.file(&naming, Some(&process(7, &log, &[])))
        };
        assert_eq!(
            of("one of", b"/w/tests/a_test.cc").unwrap(),
            "tests/a_test.cc"
        );
        assert_eq!(of("one of", b"../src/tool.c").unwrap(), "CMakeLists.txt");
        assert_eq!(of("two", b"/usr/lib/main.c").unwrap(), "t/CMakeLists.txt");
        assert_eq!(of("three", b"src/tool.c").unwrap(), "src/tool.c");
        assert_eq!(Listed::default().file(&naming, None), None);
    }

    #[test]
    fn a_program_of_no_framework_failed_if_it_said_so_or_was_the_last() {
        let run = |exits: [&str; 2], code| {
            let processes = exits.iter().zip(1..).map(|(exit, at)| {
                let mut log = started(1, at, &[&format!("t{at}")]);
                log.extend(record(6, 0, at, exit, &[]));
                process(at, &log, &[])
            });
            let tests = credited(processes.collect(), Vec::new(), code).into_iter();
            let status = tests.map(|test| test.split(' ').nth(1).unwrap()[..4].to_owned());
            status.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(run(["0", "0"], 0), "pass pass");
        assert_eq!(run(["1", "0"], 0), "pass pass");
        assert_eq!(run(["1", "0"], 2), "fail pass");
        assert_eq!(run(["", ""], 2), "pass fail");
    }

    #[test]
    fn a_log_that_was_cut_is_read_as_far_as_it_goes() {
        let mut log = started(1, 10, &["all"]);
        let whole = log.len();
        log.extend(record(6, 0, 12, "0", &[1, 2]));
        let read = process(7, &log[..log.len() - 1], &[]);
        assert!(!read.finished && read.rest.is_empty());
        assert_eq!(records(&log[..whole + 5]).count(), 2);
        assert_eq!(legible(b"a\nb\xff"), "a\\nb\u{fffd}");
    }

    /// `/w`, with a build in `/w/build`.
    fn naming(files: &[String]) -> Naming<'_> {
        Naming {
            workspace: Path::new("/w"),
            builds: &[],
            files,
            tests: files.len(),
        }
    }

    #[test]
    fn a_record_may_say_nothing_of_use() {
        let wide = |text: &str| {
            let units = text.encode_utf16().flat_map(u16::to_le_bytes);
            String::from_utf8(units.collect()).unwrap()
        };
        assert!(process(1, &[], &[]).rest.is_empty());
        assert_eq!(legible(b""), "");
        let cut = record(1, 0, 1, "name", &[]);
        assert_eq!(records(&cut[..cut.len() - 1]).count(), 0);
        // Where something runs that is not known of.
        let mut log = record(13, 0, 1, "/w", &[]);
        log.extend(record(2, 0, 1, "sh\0x", &[]));
        log.extend(record(13, 0, 1, "/w", &[]));
        log.extend(record(12, 0, 1, &wide("=C:=C:\\a\0A=b\0none\0\0"), &[]));
        log.extend(record(4, 1, 2, "a.cc\nA", &[]));
        log.extend(record(3, 1, 3, "", &[4]));
        log.extend(record(99, 1, 3, "", &[]));
        let read = process(1, &log, &[]);
        assert_eq!(read.ancestors[0].words, ["sh", "x"]);
        assert_eq!(read.ancestors[0].directory, Path::new("/w"));
        assert_eq!(read.environment, ["A=b"]);
        assert_eq!(read.tests[0].reached, Reached(vec![4]));
        name_kinds(&mut []);
        assert_eq!(changes(&[], &[]), Vec::<String>::new());
    }

    #[test]
    fn a_log_of_ctest_s_may_say_little() {
        assert!(listed("").is_empty());
        let text =
            "a Test: b\nTest time = 1 sec\n1/1 Test: t\na Test: b\nCommand: \nTest time = x\n";
        let tests = listed(text);
        assert_eq!(tests.len(), 1);
        assert_eq!(
            (&tests[0].command, tests[0].milliseconds),
            (&Vec::new(), None)
        );
        let told = declared(
            "set_tests_properties(a)\nset_tests_properties(b PROPERTIES _BACKTRACE_TRIPLES \"c\" SKIP_RETURN_CODE \"7\nset_tests_properties(c PROPERTIES _BACKTRACE_TRIPLES \"\n",
        );
        let judged = Declared {
            judged: true,
            ..Declared::default()
        };
        assert_eq!(told["b"], judged);
        assert_eq!(told.len(), 2);
    }

    #[test]
    fn automake_s_tests_are_what_its_driver_was_told() {
        let root =
            std::env::temp_dir().join(format!("supercov-cpp-automake-{}", std::process::id()));
        std::fs::create_dir_all(root.join("t")).unwrap();
        for (name, result) in [
            ("a", ":test-result: PASS\n"),
            ("b", ":test-result: SKIP x\n:test-result: SKIP\n"),
            ("c", ""),
        ] {
            std::fs::write(root.join(format!("t/{name}.trs")), result).unwrap();
        }
        let driver = |options: &str, command: &str| {
            let options = options.split_whitespace().map(str::to_owned);
            let words = ["sh".to_owned(), "../build-aux/test-driver".to_owned()].into_iter();
            Ancestor {
                words: words
                    .chain(options)
                    .chain(command.split_whitespace().map(str::to_owned))
                    .collect(),
                directory: root.join("t"),
            }
        };
        let of = |name: &str| format!("--test-name {name} --trs-file {name}.trs");
        let run = |began: u64, ancestor: Ancestor, argument: &str| Process {
            began,
            arguments: vec![argument.to_owned()],
            ancestors: vec![Ancestor::default(), ancestor],
            ..Process::default()
        };
        let processes = [
            run(5, driver(&of("a"), "-- ./a -v"), "/w/.libs/lt-a"),
            run(3, driver(&of("a"), "-- ./a -v"), "/w/other"),
            run(6, driver(&of("b"), "./b"), "./b"),
            run(7, driver(&of("c"), "-- ./c"), "./c"),
            run(8, driver("--test-name d", ""), "./d"),
            run(9, driver("", ""), "./e"),
            run(9, driver("--test-name", ""), "./e"),
        ];
        assert!(of_automake(&[], &root).is_empty());
        assert!(of_automake(&[Process::default()], &root).is_empty());
        let tests = of_automake(&processes, &root);
        let said = tests
            .iter()
            .map(|test| format!("{} {} {}", test.name, test.status, test.command.join(" ")));
        assert_eq!(
            said.collect::<Vec<_>>(),
            ["t/a passed ./a -v", "t/b failed ./b", "t/c failed ./c"]
        );
        assert!(tests[0].is(&processes[0]) && !tests[0].is(&processes[1]));
        assert!(tests.iter().all(|test| test.milliseconds.is_some()));
        assert_eq!(only_wraps(&tests, &processes[2]), None);
        std::fs::write(root.join("t/b.trs"), ":test-result: SKIP\n").unwrap();
        assert_eq!(of_automake(&processes, &root)[1].status, "skipped");
        std::fs::remove_file(root.join("t/c.trs")).unwrap();
        assert_eq!(of_automake(&processes, &root)[2].milliseconds, None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paths_are_named_as_the_project_has_them() {
        let files = ["tests/a_test.cc".to_owned()];
        let naming = naming(&files);
        assert_eq!(
            naming.file("../a_test.cc").as_deref(),
            Some("tests/a_test.cc")
        );
        assert_eq!(
            naming.file("tests/a_test.cc").as_deref(),
            Some("tests/a_test.cc")
        );
        assert_eq!(naming.file("st.cc"), None);
        for outside in ["/", "/no/such/place", ".."] {
            assert_eq!(naming.local(Path::new(outside)), None, "{outside}");
        }
        let program = |argument: &str| {
            naming.command(&process(
                1,
                &started(1, 1, &[argument, "/no/such", "/w/a"]),
                &[],
            ))
        };
        assert_eq!(program("/no/such/tool.exe"), "tool /no/such a");
    }

    #[test]
    fn who_started_whom_is_told_by_when() {
        let of = |pid: u64, parent: u64, began: u64, ended: Option<u64>| Process {
            pid,
            parent,
            began,
            ended: ended.unwrap_or_default(),
            finished: ended.is_some(),
            ..Process::default()
        };
        assert!(parents(&[]).is_empty());
        let started = [
            of(1, 0, 1, Some(10)),
            of(2, 1, 5, None),
            of(3, 2, 6, None),
            of(4, 1, 20, None),
            // It became another program.
            of(4, 1, 21, None),
        ];
        assert_eq!(parents(&started), [None, Some(0), Some(1), None, Some(3)]);
    }

    #[test]
    fn a_test_that_ran_twice_is_as_bad_as_its_worst() {
        let once = |pid: u64, at: u64, how: &str, number: u32| {
            let mut log = started(9, at, &["/w/all"]);
            log.extend(record(4, 1, at, "a.cc\nA", &[]));
            log.extend(record(5, 1, at + 1, how, &[number]));
            process(pid, &log, &[])
        };
        for (one, two) in [("p", "f"), ("f", "p")] {
            let processes = vec![once(1, 1, one, 1), once(2, 5, two, 99)];
            assert_eq!(credited(processes, Vec::new(), 0), ["all/A failed: 1"]);
        }
        assert!(credited(Vec::new(), Vec::new(), 0).is_empty());
        // A program that names its framework and has no test.
        let mut none = started(1, 1, &["/w/all"]);
        none.extend(record(3, 1, 2, "", &[]));
        assert!(credited(vec![process(1, &none, &[])], Vec::new(), 0).is_empty());

        // What starts before a test does is none of the test's.
        let mut parent = started(1, 1, &["/w/all"]);
        parent.extend(record(4, 1, 10, "a.cc\nA", &[]));
        parent.extend(record(5, 1, 20, "p", &[]));
        let early = process(2, &started(1, 5, &["/w/child"]), &[0, 1]);
        assert_eq!(
            credited(vec![process(1, &parent, &[]), early], Vec::new(), 0),
            [
                "all/A passed: ",
                "all/all#<outside every test> passed (setup): 1"
            ]
        );
    }

    /// What writes where the command does is not read by a script.
    #[cfg(unix)]
    #[test]
    fn a_program_that_writes_where_the_command_does_judges_itself() {
        let (reader, _writer) = std::io::pipe().unwrap();
        let mut pipes = Pipes::default();
        pipes.given(&reader);
        let own = format!("1{}", crate::cpp_streams::names(&reader)[0]);
        let mut terminal = started(1, 1, &["/w/all"]);
        terminal.extend(record(9, 0, 1, "1/dev/tty", &[]));
        assert!(!process(1, &terminal, &[]).redirected);
        for (told, redirected) in [(own.as_str(), false), ("1|other", true)] {
            let mut log = started(1, 1, &["/w/all"]);
            log.extend(record(9, 0, 1, told, &[]));
            assert_eq!(
                super::process(1, &log, &[], &pipes).redirected,
                redirected,
                "{told}"
            );
            // Another command can give the same name to a script's own pipe.
            assert!(process(1, &log, &[]).redirected);
        }
    }

    /// Only ctest knows how a test went whose output a script reads.
    #[test]
    fn ctest_judges_what_it_says_more_of() {
        let test = |name: &str, judged: bool| Listed {
            name: name.into(),
            command: vec!["sh".into(), format!("{name}.sh")],
            status: "passed".into(),
            build: "/w".into(),
            told: Declared {
                judged,
                ..Declared::default()
            },
            ..Listed::default()
        };
        let mut read = started(1, 1, &["/w/all"]);
        read.extend(record(2, 1, 1, "sh\0a.sh\0", &[]));
        read.extend(record(9, 1, 1, "1x", &[]));
        read.extend(record(4, 1, 2, "a.cc\nA", &[]));
        read.extend(record(5, 1, 3, "p", &[]));
        let mut plain = started(1, 1, &["/w/plain"]);
        plain.extend(record(2, 0, 1, "sh\0b.sh\0", &[]));
        let mut empty = process(3, &[], &[]);
        empty.ancestors.push(Ancestor::default());
        let processes = vec![process(1, &read, &[]), process(2, &plain, &[]), empty];
        let tests = vec![
            test("a", false),
            test("b", true),
            test("c", true),
            test("d", false),
        ];
        let files = Vec::new();
        let recorded = credit(processes, tests, &naming(&files), &measured(), 0);
        let judged = recorded.programs.iter().map(|program| {
            let by = program.judged.as_ref().map_or("itself", |(name, _)| name);
            format!("{} {by}", program.cases[0].name)
        });
        assert_eq!(
            judged.collect::<Vec<_>>(),
            ["A a", "b b", "c c", "d itself"]
        );
    }

    #[test]
    fn every_number_of_every_test_and_of_none_is_there_once() {
        let test = |reached: &[u32]| Test {
            reached: Reached(reached.to_vec()),
            ..Test::default()
        };
        let process = |tests: Vec<Test>, rest: &[u32]| Process {
            tests,
            rest: Reached(rest.to_vec()),
            ..Process::default()
        };
        let processes = [
            process(vec![test(&[7, 65535, 65536]), test(&[7, 0])], &[3, 7]),
            process(vec![], &[u32::MAX, 131_071]),
        ];
        let all = [0, 3, 7, 65535, 65536, 131_071, u32::MAX];
        assert_eq!(everything(&processes), BTreeSet::from(all));
        assert_eq!(everything(&[]), BTreeSet::new());
    }
}
