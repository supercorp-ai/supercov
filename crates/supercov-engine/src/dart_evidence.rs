//! Reading what the Dart runtime wrote: which test reached which numbers.
//!
//! Every isolate leaves a file of its own, made of frames: a letter, a length,
//! and as many bytes. It is written as the tests go, so an isolate that dies
//! leaves all but what it was in the middle of, and a last frame that is cut
//! short is one nobody finished.
//!
//! An isolate a test starts, or a program, does not know which test it works
//! for. It writes when it reached each number, and here is known what ran
//! then.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::dart_project::{DartNumbers, PreparedDartProject};
use crate::fault_fs as fs;
use crate::owned_evidence::{
    OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, Probes, ended, exact_per_test,
    owned_attribution_limitations, read_ends,
};

/// What a test file reaches as it is loaded and between its tests.
const OUTSIDE: &str = "#<outside every test>";

/// Earlier reports joined distinct declarations with the same title. Their
/// cached verdicts can name a test that is no longer in the plan.
pub(crate) const DART_FRONTEND_VERSION: &str = "dart-owned-v2";

const DART: &str = "dart-test";
const FLUTTER: &str = "flutter-test";

/// Directories that Dart packages keep tests of one kind in.
const KINDS: &[(&str, &str)] = &[
    ("integration_test", "e2e"),
    ("patrol_test", "e2e"),
    ("test_driver", "e2e"),
];

/// How Dart's runners attribute what they record: both are made of one
/// package, which runs a file's tests one after another in an isolate of their
/// own.
pub fn dart_declaration() -> FrontendRunDeclaration {
    let runner = |name: &str| {
        let mut limitations = owned_attribution_limitations(name);
        limitations.push(FrontendLimitation {
            id: format!("{name}-other-processes"),
            scopes: vec![FrontendLimitationScope::Test],
            reason: "what a program that a test started reaches is the test's where one test file ran at that moment, and is recorded for the run where several did".into(),
        });
        FrontendRunnerDeclaration {
            runner: name.into(),
            execution_model: ExecutionModel::SerialInProcess,
            attribution: exact_per_test(),
            limitations,
        }
    };
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-dart".into(),
        frontend_version: DART_FRONTEND_VERSION.into(),
        language: "dart".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: vec![runner(DART), runner(FLUTTER)],
        structural_limitations: Vec::new(),
    }
}

/// What a Dart run's numbers mean.
pub fn dart_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "dart".into(),
        variant: "dart-owned-probes-v1".into(),
        name: "supercov-dart-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the packages' own Dart sources was observed; explicit manifest limitations identify unmeasured Dart surfaces.".into(),
        measured: vec![
            "owned Dart statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for the tests of package:test and flutter_test".into(),
        ],
        not_measured: vec![
            "generated code, dependencies, and Dart outside the lib, bin and web of a package".into(),
            "constant expressions and const constructors, which run before the program does".into(),
            "code compiled to JavaScript or WebAssembly, or run on a device".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// The probes that the numbers reached prove, in the order they were told of
/// and as often: a test tells of hundreds.
#[derive(Default)]
struct Reached(Vec<u32>);

impl Reached {
    fn add(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    fn number(&mut self, number: u32, numbers: &DartNumbers) {
        let proven = numbers.proven_by(number).iter();
        self.0.extend(proven);
    }

    /// Each probe once, by its number. `seen` has a bit for each of them, and
    /// none is set before or after.
    fn probes(self, seen: &mut Vec<u64>) -> Probes {
        let words = self
            .0
            .iter()
            .max()
            .map_or(0, |last| *last as usize / 64 + 1);
        seen.resize(seen.len().max(words), 0);
        let mut different = 0;
        for probe in self.0 {
            let word = &mut seen[probe as usize / 64];
            let bit = 1 << (probe % 64);
            different += usize::from(*word & bit == 0);
            *word |= bit;
        }
        let mut probes = Vec::with_capacity(different);
        for (place, word) in seen[..words].iter_mut().enumerate() {
            let mut left = std::mem::take(word);
            while left != 0 {
                probes.push((place as u32 * 64 + left.trailing_zeros(), 1));
                left &= left - 1;
            }
        }
        probes.into_iter().collect()
    }
}

/// A test an isolate told of, or a set-up of several.
struct Unit {
    /// Which of the isolate's test files it is of.
    by: u32,
    name: String,
    set_up: bool,
    tags: Vec<String>,
    /// When it began, in microseconds, and how and when it ended: unknown
    /// where its isolate died with it.
    began: u64,
    end: Option<(u32, u64)>,
    reached: Reached,
}

#[derive(Default)]
struct Isolate {
    /// Its process, and what is the same for every isolate that shares its
    /// program.
    program: (u32, u32),
    /// The test files whose `main` it ran.
    files: Vec<String>,
    /// From the first of them to the last it wrote.
    alive: (u64, u64),
    units: BTreeMap<u32, Unit>,
    rest: Reached,
    /// The numbers it reached without a test file, and when.
    alone: Vec<(u64, u32)>,
    /// How many tests it said it was to run, where it said so.
    tests: Option<usize>,
    skipped: Vec<String>,
}

/// The frames of an evidence file, up to one its isolate did not finish.
fn frames(bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let (kind, after) = rest.split_first()?;
        let (length, after) = after.split_first_chunk::<4>()?;
        let (content, after) = after.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        rest = after;
        Some((*kind, content))
    })
}

/// The `N` numbers `content` begins with, and what is after them.
fn numbers<const N: usize>(content: &[u8]) -> Option<([u32; N], &[u8])> {
    let (numbers, rest) = content.split_at_checked(4 * N)?;
    let mut read = numbers.as_chunks::<4>().0.iter();
    let read = [(); N].map(|()| u32::from_le_bytes(*read.next().expect("there are as many")));
    Some((read, rest))
}

fn time(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

/// Text as a report can hold it, whose names have no line breaks in them.
fn legible(text: &[u8]) -> String {
    let mut written = String::with_capacity(text.len());
    let text = String::from_utf8_lossy(text);
    text.chars().for_each(|character| {
        if character.is_control() {
            written.extend(character.escape_default());
        } else {
            written.push(character);
        }
    });
    written
}

impl Isolate {
    fn read(bytes: &[u8], proven: &DartNumbers) -> Self {
        let mut isolate = Self::default();
        for (kind, content) in frames(bytes) {
            // One of another version's would be of another length.
            let _ = isolate.take(kind, content, proven);
        }
        isolate
    }

    fn take(&mut self, kind: u8, content: &[u8], proven: &DartNumbers) -> Option<()> {
        match kind {
            b'P' => {
                let ([process, program], _) = numbers(content)?;
                self.program = (process, program);
            }
            b'F' => {
                let ([low, high], file) = numbers(content)?;
                let now = time(low, high);
                if self.files.is_empty() {
                    self.alive = (now, now);
                }
                self.files.push(legible(file));
            }
            b'T' => {
                let ([id, by, instead, set_up, low, high], name) = numbers(content)?;
                // What an attempt that failed and was followed by another
                // reached is no evidence that anything works.
                self.units.remove(&instead);
                let began = time(low, high);
                self.alive.1 = began;
                let unit = Unit {
                    by,
                    name: legible(name),
                    set_up: set_up == 1,
                    tags: Vec::new(),
                    began,
                    end: None,
                    reached: Reached::default(),
                };
                self.units.insert(id, unit);
            }
            b'G' => {
                let ([id], tag) = numbers(content)?;
                self.units.get_mut(&id)?.tags.push(legible(tag));
            }
            b'E' => {
                let ([id, status, low, high], _) = numbers(content)?;
                let now = time(low, high);
                self.alive.1 = now;
                self.units.get_mut(&id)?.end = Some((status, now));
            }
            b'H' => {
                let ([id], content) = numbers(content)?;
                let reached = self.reached(id)?;
                for number in content.as_chunks::<4>().0 {
                    reached.number(u32::from_le_bytes(*number), proven);
                }
            }
            b'N' => {
                let ([_, tests], _) = numbers(content)?;
                self.tests = Some(tests as usize);
            }
            b'S' => {
                let ([_], name) = numbers(content)?;
                self.skipped.push(legible(name));
            }
            b'A' => {
                let ([low, high, number], _) = numbers(content)?;
                self.alone.push((time(low, high), number));
            }
            _ => {}
        }
        Some(())
    }

    /// What the unit `id` reached: the isolate itself, where that is 0. `None`
    /// for one whose attempt was followed by another.
    fn reached(&mut self, id: u32) -> Option<&mut Reached> {
        if id == 0 {
            return Some(&mut self.rest);
        }
        Some(&mut self.units.get_mut(&id)?.reached)
    }

    /// The units that ran at a time.
    fn running(&self, at: u64) -> impl Iterator<Item = u32> {
        self.units
            .iter()
            .filter(move |(_, unit)| {
                unit.began <= at && unit.end.is_none_or(|(_, ended)| at <= ended)
            })
            .map(|(id, _)| *id)
    }
}

/// Which isolate and which of its units an isolate of the program `program`
/// worked for at a time: `None` where that is not certain.
fn worked_for(isolates: &[Isolate], program: (u32, u32), at: u64) -> Option<(usize, u32)> {
    let with_tests = || {
        isolates
            .iter()
            .enumerate()
            .filter(|(_, isolate)| !isolate.files.is_empty())
    };
    let alive = |(_, isolate): &(usize, &Isolate)| {
        let (first, last) = isolate.alive;
        first <= at && at <= last
    };
    // An isolate that a test starts shares its program. Another process says
    // nothing but the time.
    let mut same = with_tests().filter(|(_, isolate)| isolate.program == program);
    let (place, isolate) = match (same.next(), same.next()) {
        (Some(one), None) => one,
        (Some(_), Some(_)) => return None,
        (None, _) => {
            let mut then = with_tests().filter(alive);
            match (then.next(), then.next()) {
                (Some(one), None) => one,
                _ => return None,
            }
        }
    };
    let mut running = isolate.running(at);
    match (running.next(), running.next()) {
        (Some(unit), None) => Some((place, unit)),
        (None, _) => Some((place, 0)),
        _ => None,
    }
}

/// What the run has to say of a test, of a set-up, or of what ran outside
/// both.
struct Record {
    tags: Vec<String>,
    setup: bool,
    status: &'static str,
    duration_ms: Option<u64>,
    reached: Reached,
}

impl Record {
    /// Another test of its name: a file may have several, and run on several
    /// platforms.
    fn again(&mut self, other: Self) {
        self.reached.add(other.reached);
        if ended(other.status) > ended(self.status) {
            self.status = other.status;
        }
        if let Some(milliseconds) = other.duration_ms {
            *self.duration_ms.get_or_insert_default() += milliseconds;
        }
    }
}

/// What a run recorded, and what its report calls each test.
pub struct DartRecorded {
    pub evidence: OwnedEvidence,
    pub outcomes: Vec<OwnedTestOutcome>,
    /// What cannot be known, where a test never said that it ended.
    pub limitation: Option<serde_json::Value>,
}

/// What the run says of the tests that never ended, the first of its files
/// being `file`: what they reached is not known.
fn unreported(isolates: &[Isolate], file: &str) -> Option<serde_json::Value> {
    let units = isolates.iter().flat_map(|isolate| isolate.units.values());
    let lost = units
        .filter(|unit| unit.end.is_none() && !unit.set_up)
        .map(|unit| unit.name.as_str())
        .collect::<BTreeSet<_>>();
    let count = lost.len();
    let tests = lost.into_iter().take(3).collect::<Vec<_>>().join(", ");
    (count > 0).then(|| {
        serde_json::json!({
            "id": "dart-test-did-not-report",
            "kind": "semantic-safety",
            "file": file,
            "source": "",
            "line": 1,
            "column": 1,
            "reason": format!(
                "{count} test(s) never ended ({tests}), so what only they ran reads as not run: a process that ends with a test in it cannot say what that test reached"
            ),
        })
    })
}

/// Says what kind each test is of: the one a tag names, or else its directory.
pub(crate) fn name_kinds(results: &mut [RawTestResult]) {
    results.iter_mut().for_each(|result| {
        let by_tag = crate::test_kind::from_tags(&result.provenance.tags);
        let kind = by_tag.unwrap_or_else(|| {
            crate::test_kind::from_path_where(result.test_file.as_deref(), KINDS)
        });
        result.provenance.kind = kind.into();
    });
}

/// Reads what the isolates of a run wrote in `directory`. `exit_code` is how
/// the command that started them ended.
pub fn read_dart_evidence(
    directory: &Path,
    project: &PreparedDartProject,
    exit_code: i32,
) -> Result<DartRecorded, String> {
    let unreadable = |error| format!("{}: {error}", directory.display());
    // fault-site: dart-evidence.read-dir
    let paths = fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .map_err(unreadable)?;
    let paths = paths.into_iter().collect::<Vec<_>>();
    let isolates = crate::threads::parallel_map(&paths, |path| {
        // fault-site: dart-evidence.read
        Ok(Isolate::read(&fs::read(path)?, &project.numbers))
    });
    let isolates = isolates
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)?;
    let file = project.files.sources.first().map_or("", String::as_str);
    let limitation = unreported(&isolates, file);
    Ok(DartRecorded {
        limitation,
        ..assemble(isolates, project, exit_code)
    })
}

fn assemble(
    mut isolates: Vec<Isolate>,
    project: &PreparedDartProject,
    exit_code: i32,
) -> DartRecorded {
    let proven = &project.numbers;
    let mut outside = Reached::default();
    for place in 0..isolates.len() {
        for (at, number) in std::mem::take(&mut isolates[place].alone) {
            let owner = if isolates[place].files.is_empty() {
                worked_for(&isolates, isolates[place].program, at)
            } else {
                // Before its test file's `main` ran.
                Some((place, 0))
            };
            owner
                .and_then(|(place, unit)| isolates[place].reached(unit))
                .unwrap_or(&mut outside)
                .number(number, proven);
        }
    }
    let mut records = Vec::<((String, String), Record)>::new();
    let mut places = BTreeMap::<(String, String), usize>::new();
    let mut add = |identity: (String, String), record: Record| {
        let place = *places.entry(identity.clone()).or_insert(records.len());
        match records.get_mut(place) {
            Some((_, first)) => first.again(record),
            None => records.push((identity, record)),
        }
    };
    for isolate in isolates {
        let ran = isolate.units.values().filter(|unit| !unit.set_up).count();
        for unit in isolate.units.into_values() {
            let file = isolate.files.get(unit.by as usize);
            let file = file.cloned().unwrap_or_default();
            // Most set-ups have nothing of the project's to say.
            if unit.set_up && unit.reached.0.is_empty() {
                continue;
            }
            let status = match unit.end {
                Some((1, _)) => "passed",
                Some((2, _)) => "skipped",
                _ => "failed",
            };
            let record = Record {
                tags: unit.tags,
                setup: unit.set_up,
                status,
                duration_ms: unit
                    .end
                    .map(|(_, ended)| ended.saturating_sub(unit.began) / 1000),
                reached: unit.reached,
            };
            let name = without_its_file(&unit.name, &file).to_owned();
            add((file, name), record);
        }
        if let [file] = isolate.files.as_slice() {
            // Asked for some of its tests only, it says nothing of the others.
            let all = isolate.tests.is_some_and(|tests| ran >= tests);
            for name in isolate.skipped.into_iter().filter(|_| all) {
                let record = Record {
                    tags: Vec::new(),
                    setup: false,
                    status: "skipped",
                    duration_ms: None,
                    reached: Reached::default(),
                };
                add((file.clone(), name), record);
            }
            if !isolate.rest.0.is_empty() {
                let record = Record {
                    tags: Vec::new(),
                    setup: true,
                    status: "passed",
                    duration_ms: None,
                    reached: isolate.rest,
                };
                add((file.clone(), OUTSIDE.to_owned()), record);
            }
        } else {
            outside.add(isolate.rest);
        }
    }
    if !outside.0.is_empty() {
        // Where no test was told of, all of the run is here, and what ran in
        // a run that failed is no evidence that anything works.
        let failed = exit_code != 0 && records.is_empty();
        let record = Record {
            tags: Vec::new(),
            setup: true,
            status: if failed { "failed" } else { "passed" },
            duration_ms: None,
            reached: outside,
        };
        records.push(((".".to_owned(), OUTSIDE.to_owned()), record));
    }
    let runner_of = |file: &str| {
        let package = project.files.package_of(file);
        let pubspec = package.and_then(|package| project.files.packages.get(package));
        if pubspec.is_some_and(|pubspec| pubspec.flutter) {
            FLUTTER
        } else {
            DART
        }
    };
    let mut seen = Vec::new();
    let (tests, outcomes) = records
        .into_iter()
        .map(|((file, name), record)| {
            let runner = runner_of(&file).to_owned();
            let outcome = OwnedTestOutcome {
                name: name.clone(),
                package: file.clone(),
                file: Some(file.clone()).filter(|file| file != "."),
                status: record.status.to_owned(),
                runner: runner.clone(),
                attributed: true,
                setup: record.setup,
            };
            let test = OwnedTestEvidence {
                name,
                package: file,
                status: record.status.to_owned(),
                duration_ms: record.duration_ms,
                runner,
                tags: record.tags,
                unattributed: false,
                probes: record.reached.probes(&mut seen),
                vectors: Vec::new(),
            };
            (test, outcome)
        })
        .unzip();
    let mut evidence = OwnedEvidence {
        global: Vec::new(),
        tests,
        widths: project.decision_widths.clone(),
        decision_vectors: Vec::new(),
    };
    read_ends(&mut evidence, &project.probes);
    DartRecorded {
        evidence,
        outcomes,
        limitation: None,
    }
}

/// A test's name without its file's, which a program that puts several files
/// into one puts before it.
fn without_its_file<'n>(name: &'n str, file: &str) -> &'n str {
    match name.split_once(' ') {
        Some((first, rest))
            if first.ends_with(".dart")
                && file
                    .strip_suffix(first)
                    .is_some_and(|before| before.is_empty() || before.ends_with('/')) =>
        {
            rest
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dart_project::{discover_dart_files, prepare_dart_project};
    use crate::test_directory::TestDirectory;

    const PASSED: u32 = 1;
    const FAILED: u32 = 0;
    const SKIPPED: u32 = 2;

    /// What an isolate writes: frame after frame, its times in milliseconds.
    #[derive(Default)]
    struct Written(Vec<u8>);

    impl Written {
        /// An isolate of the process `process`, whose program is `program`.
        fn of(process: u32, program: u32) -> Self {
            Self::default().frame(b'P', &[process, program], "file:///copy/a.dart")
        }

        /// One that runs a test file from `at` on.
        fn testing(file: &str, at: u32) -> Self {
            Self::of(1, 1).file(file, at)
        }

        fn frame(mut self, kind: u8, numbers: &[u32], text: &str) -> Self {
            let length = numbers.len() * 4 + text.len();
            self.0.push(kind);
            self.0.extend((length as u32).to_le_bytes());
            self.0
                .extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
            self.0.extend(text.as_bytes());
            self
        }

        fn file(self, file: &str, at: u32) -> Self {
            self.frame(b'F', &[at * 1000, 0], file)
        }

        /// The test `id` of the first test file.
        fn test(self, id: u32, name: &str, at: u32) -> Self {
            self.frame(b'T', &[id, 0, 0, 0, at * 1000, 0], name)
        }

        fn set_up(self, id: u32, name: &str, at: u32) -> Self {
            self.frame(b'T', &[id, 0, 0, 1, at * 1000, 0], name)
        }

        fn reached(self, id: u32, numbers: &[u32]) -> Self {
            self.frame(b'H', &[&[id], numbers].concat(), "")
        }

        fn ended(self, id: u32, status: u32, at: u32) -> Self {
            self.frame(b'E', &[id, status, at * 1000, 0], "")
        }

        /// What an isolate that runs no test file reached.
        fn alone(self, number: u32, at: u32) -> Self {
            self.frame(b'A', &[at * 1000, 0, number], "")
        }
    }

    struct Run {
        directory: TestDirectory,
        project: PreparedDartProject,
    }

    impl Run {
        /// The numbers of its project: `f()` 1, `g(..)` 2 and the ends of its
        /// decision 3 to 5, `h(..)` 6 and the ends of its 7 to 11, `i()` 12.
        fn new() -> Self {
            let root = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
            for (file, text) in [
                ("pubspec.yaml", "name: a\nworkspace:\n  - packages/b\n"),
                (
                    "lib/a.dart",
                    "a() { f(); }\nb(x, y) { g(x && y); }\nc(x, y, z) { h((x || y) && z); }\n",
                ),
                (
                    "packages/b/pubspec.yaml",
                    "name: b\ndependencies:\n  flutter:\n    sdk: flutter\n",
                ),
                ("packages/b/lib/b.dart", "d() { i(); }\n"),
            ] {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let files = discover_dart_files(&root, false).unwrap();
            let project = prepare_dart_project(&root, Path::new("/copy"), files, None).unwrap();
            fs::create_dir(root.join("evidence")).unwrap();
            Self {
                directory: root,
                project,
            }
        }

        fn read(&self, isolates: &[Written], exit_code: i32) -> DartRecorded {
            let directory = self.directory.join("evidence");
            for (number, written) in isolates.iter().enumerate() {
                fs::write(directory.join(format!("{number}")), &written.0).unwrap();
            }
            read_dart_evidence(&directory, &self.project, exit_code).unwrap()
        }

        /// What a probe is, by what it is of.
        fn probe(&self, probe: u32) -> String {
            use crate::go_instrumenter::GoProbeTarget as Target;
            let points = &self.project.manifest.points;
            match &self.project.probes[&u64::from(probe)].target {
                Target::Statement { id } => {
                    let point = points.iter().find(|point| point.id == *id);
                    point.unwrap().source.clone()
                }
                Target::Function { .. } => "()".to_owned(),
                Target::Alternative { alternative, .. } => {
                    alternative.rsplit(':').next().unwrap().to_owned()
                }
                other => panic!("{other:?}"),
            }
        }

        /// Each record in a line: its file and name, how it ended and after
        /// how long, its tags, and what it reached.
        fn lines(&self, isolates: &[Written]) -> Vec<String> {
            self.lines_of(&self.read(isolates, 0))
        }

        fn lines_of(&self, recorded: &DartRecorded) -> Vec<String> {
            let both = recorded.evidence.tests.iter().zip(&recorded.outcomes);
            both.map(|(test, outcome)| {
                assert_eq!(test.name, outcome.name);
                assert_eq!(test.package, outcome.package);
                assert_eq!(test.status, outcome.status);
                assert_eq!(test.runner, outcome.runner);
                assert!(outcome.attributed && !test.unattributed);
                assert_eq!(outcome.file.as_deref().unwrap_or("."), test.package);
                let took = test.duration_ms.map_or("-".to_owned(), |ms| ms.to_string());
                let setup = if outcome.setup { " setup" } else { "" };
                let reached = test.probes.keys().map(|probe| self.probe(*probe));
                let reached = reached.filter(|probe| probe != "()").collect::<Vec<_>>();
                let vectors = test.vectors.iter().map(|vector| {
                    let evaluated = vector.key & 0b111;
                    let values = vector.key >> 24 & 0b111;
                    format!(" {}={evaluated:b}/{values:b}", vector.decision)
                });
                format!(
                    "{} {} {} {took}{setup} {:?} [{}]{}",
                    test.package,
                    test.name,
                    test.status,
                    test.tags,
                    reached.join(" "),
                    vectors.collect::<String>(),
                )
            })
            .collect()
        }
    }

    /// A test has what ran while it did, the set-ups of a file what ran for
    /// several, and what ran as the file was loaded is told of by itself.
    #[test]
    fn each_test_has_what_ran_while_it_did() {
        let run = Run::new();
        let isolate = Written::testing("test/a_test.dart", 0)
            .reached(0, &[1])
            .set_up(1, "(setUpAll)", 1)
            .reached(1, &[6])
            .ended(1, PASSED, 2)
            .set_up(2, "(tearDownAll)", 2)
            .ended(2, PASSED, 2)
            .test(3, "a", 3)
            .frame(b'G', &[3], "slow")
            .frame(b'G', &[3], "db")
            .reached(3, &[1, 2, 3])
            // `x` false, `y` true and `z` false.
            .reached(3, &[11])
            .ended(3, PASSED, 15)
            .test(4, "b", 15)
            .ended(4, SKIPPED, 15)
            .test(5, "c", 16)
            .ended(5, PASSED, 17)
            // An error after the test had ended.
            .ended(5, FAILED, 20);
        let recorded = run.read(&[isolate], 1);
        assert_eq!(
            run.lines_of(&recorded),
            [
                "test/a_test.dart (setUpAll) passed 1 setup [] [h((x || y) && z);]",
                "test/a_test.dart a passed 12 [\"slow\", \"db\"] [f(); g(x && y); false false] 0=1/0 1=111/10",
                "test/a_test.dart b skipped 0 [] []",
                "test/a_test.dart c failed 4 [] []",
                "test/a_test.dart #<outside every test> passed - setup [] [f();]",
            ]
        );
        assert_eq!(recorded.evidence.widths, [2, 3]);
        assert_eq!(recorded.limitation, None);
    }

    /// An isolate that runs no test file knows no test. What it reached is the
    /// work of the test that ran then, if that is certain.
    #[test]
    fn work_without_a_test_file_is_that_of_the_test_that_ran_then() {
        let run = Run::new();
        let one = || {
            Written::of(1, 1)
                .file("test/a_test.dart", 0)
                .test(1, "a", 10)
                .ended(1, PASSED, 20)
                .test(2, "b", 30)
                .ended(2, PASSED, 40)
        };
        let other = || {
            Written::of(1, 2)
                .file("test/b_test.dart", 35)
                .test(1, "c", 36)
                .ended(1, PASSED, 60)
        };
        // Isolates that `a` and `b` started, by their program, and another
        // that ran between them.
        assert_eq!(
            run.lines(&[
                one(),
                other(),
                Written::of(1, 1).alone(1, 15).alone(2, 38),
                Written::of(1, 1).alone(6, 25),
            ]),
            [
                "test/a_test.dart a passed 10 [] [f();]",
                "test/a_test.dart b passed 10 [] [g(x && y);]",
                "test/a_test.dart #<outside every test> passed - setup [] [h((x || y) && z);]",
                "test/b_test.dart c passed 24 [] []",
            ]
        );
        // Other processes, by the time: at 38 two test files were running,
        // and at 70 none.
        let run = Run::new();
        assert_eq!(
            run.lines(&[
                one(),
                other(),
                Written::of(2, 1 << 20).alone(1, 15).alone(2, 38),
                Written::of(3, 1 << 20).alone(6, 70).alone(12, 50),
            ]),
            [
                "test/a_test.dart a passed 10 [] [f();]",
                "test/a_test.dart b passed 10 [] []",
                "test/b_test.dart c passed 24 [] [i();]",
                ". #<outside every test> passed - setup [] [g(x && y); h((x || y) && z);]",
            ]
        );
        // Two test files of one program: which of them started it is not known.
        let run = Run::new();
        assert_eq!(
            run.lines(&[
                one(),
                Written::testing("test/b_test.dart", 0),
                Written::of(1, 1).alone(1, 15),
            ]),
            [
                "test/a_test.dart a passed 10 [] []",
                "test/a_test.dart b passed 10 [] []",
                ". #<outside every test> passed - setup [] [f();]",
            ]
        );
    }

    /// A test file's isolate that reached something before `main` ran, and a
    /// decision of an isolate that knows no test.
    #[test]
    fn work_before_a_test_file_began_is_the_file_s() {
        let run = Run::new();
        assert_eq!(
            run.lines(&[
                Written::of(1, 1)
                    .alone(1, 5)
                    .file("test/a_test.dart", 10)
                    .test(1, "a", 11)
                    .ended(1, PASSED, 20),
                // `x` and `z` true, and so the whole.
                Written::of(1, 1).alone(8, 15),
            ]),
            [
                "test/a_test.dart a passed 9 [] [true] 1=101/101",
                "test/a_test.dart #<outside every test> passed - setup [] [f();]",
            ]
        );
    }

    /// Tests that run at once, as none of `package:test`'s do.
    #[test]
    fn work_while_two_tests_ran_is_the_run_s() {
        let run = Run::new();
        assert_eq!(
            run.lines(&[
                Written::testing("test/a_test.dart", 0)
                    .test(1, "a", 1)
                    .test(2, "b", 2)
                    .ended(1, PASSED, 9)
                    .ended(2, PASSED, 9),
                Written::of(1, 1).alone(1, 5),
            ]),
            [
                "test/a_test.dart a passed 8 [] []",
                "test/a_test.dart b passed 7 [] []",
                ". #<outside every test> passed - setup [] [f();]",
            ]
        );
    }

    /// An attempt that another followed leaves nothing of what it reached.
    #[test]
    fn a_test_that_is_tried_again_is_what_the_last_attempt_was() {
        let run = Run::new();
        assert_eq!(
            run.lines(&[Written::testing("test/a_test.dart", 0)
                .test(1, "a", 1)
                .reached(1, &[1])
                .ended(1, FAILED, 2)
                .frame(b'T', &[2, 0, 1, 0, 3000, 0], "a")
                // What the first one started goes on.
                .reached(1, &[6])
                .reached(2, &[2])
                .ended(2, PASSED, 5)]),
            ["test/a_test.dart a passed 2 [] [g(x && y);]"]
        );
    }

    /// Several tests of one name, or one that ran on two platforms, are one
    /// test, which failed if one of them did.
    #[test]
    fn tests_of_one_name_are_one() {
        let run = Run::new();
        let one = Written::testing("test/a_test.dart", 0)
            .test(1, "a", 1)
            .reached(1, &[1])
            .ended(1, FAILED, 3)
            .test(2, "a", 3)
            .reached(2, &[2])
            .ended(2, PASSED, 6)
            .test(3, "b", 6)
            .ended(3, PASSED, 7);
        // Its last one was in the middle of it as the isolate died.
        let two = Written::testing("test/a_test.dart", 0)
            .test(1, "b", 1)
            .ended(1, SKIPPED, 1)
            .test(2, "c", 1)
            .ended(2, PASSED, 2)
            .test(3, "c", 2)
            .ended(3, FAILED, 4)
            .test(4, "c", 4);
        assert_eq!(
            run.lines(&[one, two]),
            [
                "test/a_test.dart a failed 5 [] [f(); g(x && y);]",
                "test/a_test.dart b passed 1 [] []",
                "test/a_test.dart c failed 3 [] []",
            ]
        );
    }

    /// Of an isolate that died there is what it had written, and the test it
    /// was in the middle of failed.
    #[test]
    fn an_isolate_that_dies_leaves_what_it_had_written() {
        let run = Run::new();
        let whole = || {
            Written::testing("test/a_test.dart", 0)
                .test(1, "a", 1)
                .reached(1, &[1])
        };
        let last = whole().reached(1, &[2]);
        for cut in whole().0.len()..last.0.len() {
            let recorded = run.read(&[Written(last.0[..cut].to_vec())], 1);
            assert_eq!(
                run.lines_of(&recorded),
                ["test/a_test.dart a failed - [] [f();]"],
                "{cut}"
            );
            let limitation = recorded.limitation.unwrap();
            assert_eq!(limitation["file"], "lib/a.dart");
            let reason = limitation["reason"].as_str().unwrap();
            assert!(
                reason.starts_with("1 test(s) never ended (a), so"),
                "{reason}"
            );
        }
        // A set-up that did not end is no test.
        let set_up = Written::testing("test/a_test.dart", 0)
            .set_up(1, "(setUpAll)", 1)
            .reached(1, &[1]);
        let recorded = run.read(&[set_up], 1);
        assert_eq!(recorded.limitation, None);
        assert_eq!(
            run.lines_of(&recorded),
            ["test/a_test.dart (setUpAll) failed - setup [] [f();]"]
        );
    }

    /// The runner says how many tests there are and which it skips. Asked for
    /// some of them, it runs fewer, and nothing is known of the others.
    #[test]
    fn skipped_tests_are_told_of_where_all_ran() {
        let run = Run::new();
        let isolate = |tests: u32| {
            Written::testing("test/a_test.dart", 0)
                .frame(b'N', &[0, tests], "")
                .frame(b'S', &[0], "b")
                .set_up(1, "(setUpAll)", 1)
                .ended(1, PASSED, 1)
                .test(2, "a", 1)
                .ended(2, PASSED, 2)
        };
        let ran = "test/a_test.dart a passed 1 [] []";
        assert_eq!(
            run.lines(&[isolate(1)]),
            [ran, "test/a_test.dart b skipped - [] []"]
        );
        assert_eq!(run.lines(&[isolate(2)]), [ran]);
        // One that does not say how many there are.
        let silent = Written::testing("test/a_test.dart", 0)
            .frame(b'S', &[0], "b")
            .test(2, "a", 1)
            .ended(2, PASSED, 2);
        assert_eq!(run.lines(&[silent]), [ran]);
    }

    /// Programs put together of several test files name each test by its file
    /// too, and what is loaded there is loaded for all of them.
    #[test]
    fn a_program_of_several_test_files_has_the_tests_of_each() {
        let run = Run::new();
        assert_eq!(
            run.lines(&[Written::testing("test/a_test.dart", 0)
                .file("test/more/b_test.dart", 1)
                .reached(0, &[6])
                .test(1, "test/a_test.dart a", 2)
                .ended(1, PASSED, 3)
                .frame(b'T', &[2, 1, 0, 0, 3000, 0], "b_test.dart b")
                .reached(2, &[1])
                .ended(2, PASSED, 4)
                .frame(b'T', &[3, 1, 0, 0, 3000, 0], "ab_test.dart b")
                .ended(3, PASSED, 4)
                .frame(b'T', &[4, 9, 0, 0, 3000, 0], "c")
                .ended(4, PASSED, 4)
                .test(5, "_test.dart d", 4)
                .ended(5, PASSED, 5)]),
            [
                "test/a_test.dart a passed 1 [] []",
                "test/more/b_test.dart b passed 1 [] [f();]",
                "test/more/b_test.dart ab_test.dart b passed 1 [] []",
                " c passed 1 [] []",
                "test/a_test.dart _test.dart d passed 1 [] []",
                ". #<outside every test> passed - setup [] [h((x || y) && z);]",
            ]
        );
    }

    /// A name goes into one line of a report.
    #[test]
    fn a_name_is_one_a_report_can_hold() {
        let run = Run::new();
        let mut isolate = Written::testing("test/a_test.dart", 0).test(1, "a\nb\u{1b}é?", 1);
        // A byte that is no UTF-8.
        *isolate.0.last_mut().unwrap() = 0xff;
        assert_eq!(
            run.lines(&[isolate.ended(1, PASSED, 1)]),
            ["test/a_test.dart a\\nb\\u{1b}é\u{fffd} passed 0 [] []"]
        );
    }

    /// A package that depends on Flutter has its tests run by it.
    #[test]
    fn a_package_s_manifest_says_which_runner_is_its() {
        let run = Run::new();
        let isolate = |file: &str| {
            Written::testing(file, 0)
                .test(1, "a", 1)
                .ended(1, PASSED, 1)
        };
        let recorded = run.read(
            &[
                isolate("packages/b/test/b_test.dart"),
                isolate("test/a_test.dart"),
            ],
            0,
        );
        let runners = recorded.outcomes.iter();
        let runners = runners.map(|outcome| outcome.runner.as_str());
        assert_eq!(runners.collect::<Vec<_>>(), ["flutter-test", "dart-test"]);
    }

    /// Where no test was told of, all there is ran outside of them: what did
    /// in a command that failed is no proof that anything works.
    #[test]
    fn what_ran_in_a_command_that_failed_proves_nothing() {
        let run = Run::new();
        let status = |isolates: &[Written], exit_code| {
            let recorded = run.read(isolates, exit_code);
            recorded.evidence.tests.last().unwrap().status.clone()
        };
        let alone = || Written::of(1, 1).alone(1, 1);
        assert_eq!(status(&[alone()], 0), "passed");
        assert_eq!(status(&[alone()], 2), "failed");
        let test = Written::of(2, 2)
            .file("test/a_test.dart", 5)
            .test(1, "a", 6)
            .ended(1, PASSED, 7);
        assert_eq!(status(&[alone(), test], 2), "passed");
        let nothing = run.read(&[Written::of(1, 1), Written::default()], 0);
        assert!(nothing.evidence.tests.is_empty());
    }

    /// What no isolate of this run could have written says nothing.
    #[test]
    fn frames_that_say_nothing_are_passed_over() {
        let run = Run::new();
        let mut isolate = Written::testing("test/a_test.dart", 0)
            .test(1, "a", 1)
            .reached(1, &[0, 900])
            .reached(1, &[])
            .reached(7, &[1])
            .ended(7, PASSED, 1)
            .frame(b'G', &[7], "none")
            .frame(b'?', &[1, 2, 3], "");
        for kind in *b"PFTGEHNSA" {
            isolate = isolate.frame(kind, &[], "ab");
        }
        assert_eq!(
            run.lines(&[isolate.ended(1, PASSED, 2)]),
            ["test/a_test.dart a passed 1 [] []"]
        );
    }

    #[test]
    fn evidence_that_cannot_be_read_says_where_it_is() {
        let run = Run::new();
        run.read(&[Written::of(1, 1)], 0);
        let directory = run.directory.join("evidence");
        for fault in [
            "fs.read_dir#dart-evidence.read-dir",
            "fs.read_dir entry#dart-evidence.read-dir",
            "fs.read#dart-evidence.read",
        ] {
            let failed = crate::fault::during(fault, || {
                read_dart_evidence(&directory, &run.project, 0).map(|_| ())
            });
            let error = failed.unwrap_err();
            let named = format!("{}: ", directory.display());
            assert!(error.starts_with(&named), "{fault}: {error}");
        }
    }

    /// A test is of the kind a tag of its names, or else its directory.
    #[test]
    fn a_test_s_tag_or_directory_says_its_kind() {
        let run = Run::new();
        let kinds = [
            ("test/a_test.dart", "", "unit"),
            ("test/b_test.dart", "integration", "integration"),
            ("integration_test/a_test.dart", "", "e2e"),
            ("packages/b/integration_test/b_test.dart", "", "e2e"),
        ];
        let isolates = kinds.map(|(file, tag, _)| {
            let isolate = Written::testing(file, 0).test(1, file, 1);
            let tagged = if tag.is_empty() {
                isolate
            } else {
                isolate.frame(b'G', &[1], tag)
            };
            tagged.ended(1, PASSED, 2)
        });
        let recorded = run.read(&isolates, 0);
        let mut run =
            crate::owned_evidence::build_frontend_run(crate::owned_evidence::OwnedRunInputs {
                declaration: dart_declaration(),
                manifest: &run.project.manifest,
                probes: &run.project.probes,
                evidence: &recorded.evidence,
                outcomes: &recorded.outcomes,
                run_id: "run",
                generated_at: "2026-01-01T00:00:00.000Z",
                test_exit_code: 0,
                coverage_model: dart_coverage_model(),
            });
        name_kinds(&mut run.request.raw_results);
        crate::frontend_protocol::validate_frontend_report_request(&run.declaration, &run.request)
            .unwrap();
        let named = run.request.raw_results.iter();
        let named = named.map(|result| (result.test.as_str(), result.provenance.kind.as_str()));
        let mut named = named.collect::<Vec<_>>();
        named.sort_unstable();
        let mut expected = kinds.map(|(file, _, kind)| (file, kind));
        expected.sort_unstable();
        assert_eq!(named, expected);
    }
}
