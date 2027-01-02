//! Reading what the PHP runtime wrote: which test reached which probes.
//!
//! Every PHP process leaves a file of its own, made of frames: a letter, a
//! length, and as many bytes. It is written as the tests go, so a process that
//! dies leaves all but what it was in the middle of, and a last frame that is
//! cut short is one nobody finished.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::fault_fs as fs;
use crate::owned_evidence::{
    ARM_TAKEN, OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, PackedVector, Probes, ended,
    exact_per_test, owned_attribution_limitations, read_ends,
};
use crate::php_project::{PhpFiles, PhpNumbers, PreparedPhpProject};

/// What a test class's own work is called, after its name: its set-up, and
/// what else runs between its tests.
const CLASS_SETUP: &str = "#<class setup>";

/// What ran before the tests and between their classes.
const OUTSIDE: &str = "#<outside every test>";

/// Earlier runs could count an order-dependent failure as a kill without
/// checking that the same tests passed on the original code.
pub(crate) const PHP_FRONTEND_VERSION: &str = "php-owned-v2";

/// Directories that PHP projects keep tests of one kind in: Laravel has its
/// tests of whole requests in `Feature` and those in a browser in `Browser`,
/// and Symfony and Codeception theirs in `Functional` and `Acceptance`.
const KINDS: &[(&str, &str)] = &[
    ("acceptance", "e2e"),
    ("browser", "e2e"),
    ("feature", "integration"),
    ("functional", "integration"),
];

/// The names PHP's tests are recorded under. ParaTest runs PHPUnit's, and a
/// project's Pest tests run in PHPUnit too.
pub(crate) const RUNNERS: [&str; 2] = ["phpunit", "pest"];

/// How PHP's runners attribute what they record. PHPUnit tells of each test
/// it runs, and Pest and ParaTest run theirs with it.
pub fn php_declaration() -> FrontendRunDeclaration {
    let runner = |name: &str| {
        let mut limitations = owned_attribution_limitations(name);
        limitations.push(FrontendLimitation {
            id: format!("{name}-data-providers"),
            scopes: vec![FrontendLimitationScope::Test],
            reason: "a data provider runs before the tests it makes, so what it reaches is recorded for the run and not for any one of them".into(),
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
        frontend_id: "supercov-php".into(),
        frontend_version: PHP_FRONTEND_VERSION.into(),
        language: "php".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: RUNNERS.map(runner).to_vec(),
        structural_limitations: Vec::new(),
    }
}

/// What a PHP run's numbers mean.
pub fn php_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "php".into(),
        variant: "php-owned-probes-v1".into(),
        name: "supercov-php-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the project's own PHP sources was observed; explicit manifest limitations identify unmeasured PHP surfaces.".into(),
        measured: vec![
            "owned PHP statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for the tests PHPUnit and Pest run".into(),
        ],
        not_measured: vec![
            "templates, installed packages, and PHP that neither phpunit.xml nor composer.json names as the project's source".into(),
            "what a data provider does for one test, which counts run-wide".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// The probes reached, and the vectors decisions had.
#[derive(Default)]
struct Reached {
    probes: Probes,
    /// In order, each once.
    vectors: Vec<(u32, u64)>,
}

impl Reached {
    fn is_empty(&self) -> bool {
        self.probes.is_empty()
    }

    fn add(&mut self, other: Self) {
        self.probes.merge(other.probes);
        self.vectors.extend(other.vectors);
        self.vectors.sort_unstable();
        self.vectors.dedup();
    }

    /// What `frames` of numbers say was reached.
    fn read(frames: &[(u8, &[u8])], numbers: &PhpNumbers) -> Self {
        let mut probes = Vec::new();
        let mut vectors = Vec::new();
        frames.iter().for_each(|(kind, content)| {
            if *kind == b'H' {
                let content = content.as_chunks::<4>().0.iter();
                let proven = content
                    .flat_map(|number| numbers.proven_by(u32::from_le_bytes(*number)).iter());
                probes.extend(proven.map(|probe| (*probe, 1)));
                return;
            }
            for number in content.as_chunks::<8>().0 {
                let number = u64::from_le_bytes(*number);
                if let Some(range) = numbers.range_of(number) {
                    vectors.push((range.decision, range.vector(number)));
                    probes.push((range.arm(number) as u32, ARM_TAKEN));
                }
            }
        });
        vectors.sort_unstable();
        vectors.dedup();
        Self {
            probes: probes.into_iter().collect(),
            vectors,
        }
    }
}

/// A test, or a test class, that a process told of.
struct Unit {
    /// `t` for a test, `p` for one Pest made, `c` for a class.
    kind: u8,
    name: String,
    /// Where it is in the project: empty where it is not.
    file: String,
    /// The groups it is in.
    groups: Vec<String>,
    /// How the test ended and how many milliseconds it took: unknown where
    /// its process died with it.
    end: Option<(String, u64)>,
    reached: Reached,
}

#[derive(Default)]
struct Process {
    /// Whose work it did where no unit of its own was running: the name of
    /// another process's evidence, and a unit's number in it.
    credit: Option<(String, u32)>,
    units: BTreeMap<u32, Unit>,
    rest: Reached,
    /// Whether the last it wrote is that it ended.
    ended: bool,
}

/// The frames of an evidence file, up to one its process did not finish.
fn frames(bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let (kind, after) = rest.split_first()?;
        let (length, after) = number(after)?;
        let (content, after) = after.split_at_checked(length as usize)?;
        rest = after;
        Some((*kind, content))
    })
}

/// The number `content` begins with, and what is after it.
fn number(content: &[u8]) -> Option<(u32, &[u8])> {
    let (number, rest) = content.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*number), rest))
}

/// Text as a report can hold it, whose names have no line breaks in them: the
/// name of a data set can be any string.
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

/// The package and the name of a test in a run, as a process calls it that
/// says where it has the copy.
pub(crate) fn identity(
    files: &PhpFiles,
    places: &[(String, String)],
    root: &str,
    name: &str,
    file: &str,
) -> (String, String) {
    let file = file.replace('\\', "/");
    let file = file.strip_prefix(&root.replace('\\', "/"));
    let file = file.unwrap_or_default().trim_start_matches('/');
    let name = if name.is_empty() {
        file.to_owned()
    } else {
        let name = legible(name.as_bytes());
        crate::workspace::project_named(&name, places).unwrap_or(name)
    };
    (files.package_of(file).to_owned(), name)
}

/// What a frame tells of a test or a class: `place` is where the copy is, as
/// the process that wrote it calls it.
fn unit(content: &[u8], place: &str) -> Option<Unit> {
    let (length, content) = number(content)?;
    let (name, content) = content.split_at_checked(length as usize)?;
    let (kind, file) = content.split_first()?;
    let file = String::from_utf8_lossy(file).replace('\\', "/");
    Some(Unit {
        kind: *kind,
        name: legible(name),
        file: file.strip_prefix(place).unwrap_or_default().to_owned(),
        groups: Vec::new(),
        end: None,
        reached: Reached::default(),
    })
}

/// Whose work a process says it does, and where the copy is.
fn beginning(content: &[u8]) -> (Option<(String, u32)>, String) {
    let text = String::from_utf8_lossy(content).replace('\\', "/");
    let (credit, place) = text.split_once('\n').unwrap_or_default();
    let credit = credit
        .split_once(':')
        .and_then(|(name, number)| Some((name.to_owned(), number.parse().ok()?)));
    (credit, format!("{place}/"))
}

fn read_process(bytes: &[u8], numbers: &PhpNumbers) -> Process {
    let mut process = Process::default();
    let mut place = String::new();
    // What each unit reached is read once all of its frames are found: most
    // suites run in one process, and what a test reached is most of its file.
    let mut told = BTreeMap::<Option<u32>, Vec<(u8, &[u8])>>::new();
    for (kind, content) in frames(bytes) {
        process.ended = kind == b'Z';
        if kind == b'P' {
            (process.credit, place) = beginning(content);
            continue;
        }
        let Some((owner, content)) = number(content) else {
            continue;
        };
        if kind == b'T' {
            let unit = unit(content, &place).map(|unit| (owner, unit));
            process.units.extend(unit);
            continue;
        }
        let unit = process.units.get_mut(&owner);
        if kind == b'G' {
            if let Some(unit) = unit {
                unit.groups = content.split(|byte| *byte == b'\n').map(legible).collect();
            }
            continue;
        }
        if kind == b'E' {
            // A fork that goes on to the end of its parent's test has no such
            // unit, and its parent says how the test ended.
            if let (Some(unit), Some((milliseconds, status))) = (unit, number(content)) {
                let status = String::from_utf8_lossy(status).into_owned();
                unit.end = Some((status, milliseconds.into()));
            }
            continue;
        }
        let owner = unit.map(|_| owner);
        told.entry(owner).or_default().push((kind, content));
    }
    let told = told.into_iter().collect::<Vec<_>>();
    let reached = crate::threads::parallel_map(&told, |(_, frames)| Reached::read(frames, numbers));
    told.iter().zip(reached).for_each(|((owner, _), reached)| {
        let unit = owner.and_then(|owner| process.units.get_mut(&owner));
        *unit.map_or(&mut process.rest, |unit| &mut unit.reached) = reached;
    });
    process
}

/// What the run has to say of a test, of a class's own work, or of what ran
/// outside both.
struct Record {
    file: String,
    groups: Vec<String>,
    setup: bool,
    status: String,
    duration_ms: Option<u64>,
    reached: Reached,
}

impl Record {
    /// Another time it ran: PHPUnit's `--repeat`, or a class whose tests
    /// several processes ran.
    fn again(&mut self, other: Self) {
        self.reached.add(other.reached);
        if ended(&other.status) > ended(&self.status) {
            self.status = other.status;
        }
        if let Some(milliseconds) = other.duration_ms {
            *self.duration_ms.get_or_insert_default() += milliseconds;
        }
    }
}

/// What a run recorded, and what its report calls each test.
pub struct PhpRecorded {
    pub evidence: OwnedEvidence,
    pub outcomes: Vec<OwnedTestOutcome>,
    /// What cannot be known, where a process never said that it ended.
    pub limitation: Option<serde_json::Value>,
}

/// What the run says of `processes` that never said that they ended, the
/// first of its files being `file`: what they ran is known up to the test
/// before the end.
fn unreported(processes: &BTreeMap<String, Process>, file: &str) -> Option<serde_json::Value> {
    // The test such a process was in the middle of, or that started it.
    let during = |process: &Process| {
        let mut units = process.units.values();
        let own = units.find(|unit| unit.kind != b'c' && unit.end.is_none());
        let started = || {
            let (name, number) = process.credit.as_ref()?;
            processes.get(name)?.units.get(number)
        };
        let unit = own.or_else(started);
        unit.map_or("no test".to_owned(), |unit| unit.name.clone())
    };
    let lost = processes.values().filter(|process| !process.ended);
    let count = lost.clone().count();
    let tests = lost.map(during).collect::<BTreeSet<_>>();
    let tests = tests.into_iter().take(3).collect::<Vec<_>>().join(", ");
    (count > 0).then(|| {
        serde_json::json!({
            "id": "php-process-did-not-report",
            "kind": "semantic-safety",
            "file": file,
            "source": "",
            "line": 1,
            "column": 1,
            "reason": format!(
                "{count} PHP process(es) ended without reporting (during {tests}), so what only they ran since the test before reads as not run: a process that a signal kills, or that becomes another program, cannot say what it ran"
            ),
        })
    })
}

/// Says what kind each test is of: the one a group of its names, or else its
/// directory.
pub(crate) fn name_kinds(results: &mut [RawTestResult]) {
    for result in results {
        let by_group = crate::test_kind::from_tags(&result.provenance.tags);
        let kind = by_group.unwrap_or_else(|| {
            crate::test_kind::from_path_where(result.test_file.as_deref(), KINDS)
        });
        result.provenance.kind = kind.into();
    }
}

/// Reads what the processes of a run wrote in `directory`: `places` turns the
/// copy's paths into the project's, and `exit_code` is how the command that
/// started them ended.
pub fn read_php_evidence(
    directory: &Path,
    project: &PreparedPhpProject,
    places: &[(String, String)],
    exit_code: i32,
) -> Result<PhpRecorded, String> {
    let unreadable = |error| format!("{}: {error}", directory.display());
    // fault-site: php-evidence.read-dir
    let paths = fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(unreadable)?;
    let processes = crate::threads::parallel_map(&paths, |path| {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        // fault-site: php-evidence.read
        let bytes = fs::read(path)?;
        Ok((name.into_owned(), read_process(&bytes, &project.numbers)))
    });
    let mut processes = processes
        .into_iter()
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(unreadable)?;
    // A data set named after a file is named after the project's.
    for unit in processes.values_mut().flat_map(|it| it.units.values_mut()) {
        if let Some(name) = crate::workspace::project_named(&unit.name, places) {
            unit.name = name;
        }
    }
    let limitation = unreported(&processes, &project.instrumented[0].0);
    Ok(PhpRecorded {
        limitation,
        ..assemble(processes, project, exit_code)
    })
}

fn assemble(
    mut processes: BTreeMap<String, Process>,
    project: &PreparedPhpProject,
    exit_code: i32,
) -> PhpRecorded {
    // What a process did for a test of another's is that test's.
    let mut outside = Reached::default();
    let rests = processes
        .values_mut()
        .map(|process| (process.credit.take(), std::mem::take(&mut process.rest)))
        .collect::<Vec<_>>();
    for (credit, rest) in rests {
        let unit =
            credit.and_then(|(name, number)| processes.get_mut(&name)?.units.get_mut(&number));
        let reached = unit.map_or(&mut outside, |unit| &mut unit.reached);
        reached.add(rest);
    }
    // An attempt that failed and was followed by another is not how the test
    // ended, and what it reached is no evidence that anything works.
    let retried = |unit: &Unit| {
        unit.end
            .as_ref()
            .is_some_and(|(status, _)| status == "retried")
    };
    let units = processes
        .into_values()
        .flat_map(|process| process.units.into_values())
        .filter(|unit| !retried(unit))
        .collect::<Vec<_>>();
    // Pest runs the classes written for PHPUnit too.
    let pest = units.iter().any(|unit| unit.kind == b'p');
    let mut records = Vec::<((String, String), Record)>::new();
    let mut places = BTreeMap::<(String, String), usize>::new();
    for unit in units {
        let setup = unit.kind == b'c';
        // Most classes have nothing of their own to say.
        if setup && unit.reached.is_empty() {
            continue;
        }
        let name = if setup {
            unit.name + CLASS_SETUP
        } else if unit.name.is_empty() {
            // A `.phpt` file has no other name.
            unit.file.clone()
        } else {
            unit.name
        };
        let (status, duration_ms) = match unit.end {
            Some((status, milliseconds)) => (status, Some(milliseconds)),
            None => (if setup { "passed" } else { "failed" }.to_owned(), None),
        };
        let identity = (project.files.package_of(&unit.file).to_owned(), name);
        let record = Record {
            file: unit.file,
            groups: unit.groups,
            setup,
            status,
            duration_ms,
            reached: unit.reached,
        };
        let place = *places.entry(identity.clone()).or_insert(records.len());
        match records.get_mut(place) {
            Some((_, first)) => first.again(record),
            None => records.push((identity, record)),
        }
    }
    if !outside.is_empty() {
        // Where no test was told of, all of the run is here, and what ran in
        // a run that failed is no evidence that anything works.
        let failed = exit_code != 0 && records.is_empty();
        let record = Record {
            file: String::new(),
            groups: Vec::new(),
            setup: true,
            status: if failed { "failed" } else { "passed" }.to_owned(),
            duration_ms: None,
            reached: outside,
        };
        records.push(((".".to_owned(), OUTSIDE.to_owned()), record));
    }
    let runner = if pest { "pest" } else { "phpunit" };
    let (tests, outcomes) = records
        .into_iter()
        .map(|((package, name), record)| {
            let outcome = OwnedTestOutcome {
                name: name.clone(),
                package: package.clone(),
                file: Some(record.file).filter(|file| !file.is_empty()),
                status: record.status.clone(),
                runner: runner.to_owned(),
                attributed: true,
                setup: record.setup,
            };
            let vectors = record.reached.vectors.into_iter();
            let test = OwnedTestEvidence {
                name,
                package,
                status: record.status,
                duration_ms: record.duration_ms,
                runner: runner.to_owned(),
                tags: record.groups,
                unattributed: false,
                probes: record.reached.probes,
                vectors: vectors
                    .map(|(decision, key)| PackedVector { decision, key })
                    .collect(),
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
    PhpRecorded {
        evidence,
        outcomes,
        limitation: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::php_project::{discover_php_files, prepare_php_project};
    use crate::test_directory::TestDirectory;

    /// What a process wrote, as the runtime writes it.
    #[derive(Default)]
    struct Written(Vec<u8>);

    impl Written {
        fn began(credit: &str, place: &str) -> Self {
            Self::default().frame(b'P', format!("{credit}\n{place}").as_bytes())
        }

        fn frame(mut self, kind: u8, content: &[u8]) -> Self {
            self.0.push(kind);
            self.0.extend((content.len() as u32).to_le_bytes());
            self.0.extend(content);
            self
        }

        fn unit(self, number: u32, kind: u8, name: &[u8], file: &str) -> Self {
            let mut content = number.to_le_bytes().to_vec();
            content.extend((name.len() as u32).to_le_bytes());
            content.extend(name);
            content.push(kind);
            content.extend(file.as_bytes());
            self.frame(b'T', &content)
        }

        fn test(self, number: u32, name: &str, file: &str) -> Self {
            self.unit(number, b't', name.as_bytes(), file)
        }

        fn of(self, kind: u8, owner: u32, content: &[u8]) -> Self {
            self.frame(kind, &[&owner.to_le_bytes(), content].concat())
        }

        fn reached(self, owner: u32, numbers: &[u32]) -> Self {
            let numbers = numbers.iter().flat_map(|number| number.to_le_bytes());
            self.of(b'H', owner, &numbers.collect::<Vec<_>>())
        }

        fn sums(self, owner: u32, numbers: &[u64]) -> Self {
            let numbers = numbers.iter().flat_map(|number| number.to_le_bytes());
            self.of(b'W', owner, &numbers.collect::<Vec<_>>())
        }

        fn ended(self, owner: u32, milliseconds: u32, status: &str) -> Self {
            let mut content = milliseconds.to_le_bytes().to_vec();
            content.extend(status.as_bytes());
            self.of(b'E', owner, &content)
        }
    }

    const NOBODY: u32 = u32::MAX;

    /// A project of two packages. Its numbers: 1 and 2 are the statements of
    /// `src/a.php`, whose decision has 54 added-up ones after them, and 4 is
    /// the statement of the other package.
    struct Run {
        directory: TestDirectory,
        project: PreparedPhpProject,
        places: Vec<(String, String)>,
    }

    impl Run {
        fn new() -> Self {
            let root = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
            for (file, text) in [
                ("src/a.php", "<?php f(); g(($a || $b) && $c);"),
                ("src/b/composer.json", "{}"),
                ("src/b/c.php", "<?php h();"),
            ] {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let files = discover_php_files(&root, "phpunit", false).unwrap();
            let project = prepare_php_project(&root, files, None).unwrap();
            let directory = root.join("evidence");
            fs::create_dir(&directory).unwrap();
            Self {
                directory: root,
                project,
                places: vec![("/copy".to_owned(), "/home".to_owned())],
            }
        }

        fn read(&self, processes: &[(&str, Written)], exit_code: i32) -> PhpRecorded {
            let directory = self.directory.join("evidence");
            for (name, written) in processes {
                fs::write(directory.join(format!("{name}.bin")), &written.0).unwrap();
            }
            read_php_evidence(&directory, &self.project, &self.places, exit_code).unwrap()
        }

        /// What the probe is, by the line and column of what it is of.
        fn probe(&self, probe: u32) -> String {
            use crate::go_instrumenter::GoProbeTarget as Target;
            let manifest = &self.project.manifest;
            match &self.project.probes[&u64::from(probe)].target {
                Target::Statement { id } => {
                    let point = manifest.points.iter().find(|it| it.id == *id);
                    point.unwrap().source.clone()
                }
                Target::Alternative { alternative, .. } => {
                    alternative.rsplit(':').next().unwrap().to_owned()
                }
                other => panic!("{other:?}"),
            }
        }

        /// Each record in a line: its package, name, file, status and time,
        /// its groups, and what it reached.
        fn lines(&self, recorded: &PhpRecorded) -> Vec<String> {
            let both = recorded.evidence.tests.iter().zip(&recorded.outcomes);
            both.map(|(test, outcome)| {
                assert_eq!(test.name, outcome.name);
                assert_eq!(test.package, outcome.package);
                assert_eq!(test.status, outcome.status);
                assert_eq!(test.runner, outcome.runner);
                assert!(outcome.attributed && !test.unattributed);
                let file = outcome.file.as_deref().unwrap_or("-");
                let took = test.duration_ms.map_or("-".to_owned(), |ms| ms.to_string());
                let setup = if outcome.setup { " setup" } else { "" };
                let reached = test.probes.keys().map(|probe| self.probe(*probe));
                let reached = reached.collect::<Vec<_>>().join(" ");
                let vectors = test.vectors.iter().map(|vector| {
                    let evaluated = vector.key & 0b111;
                    let values = vector.key >> 24 & 0b111;
                    format!(" {}={evaluated:b}/{values:b}", vector.decision)
                });
                format!(
                    "{} {} {file} {} {took}{setup} {:?} [{reached}]{}",
                    test.package,
                    test.name,
                    test.status,
                    test.tags,
                    vectors.collect::<String>(),
                )
            })
            .collect()
        }
    }

    /// A test has what ran while it did, a class what ran for all of its
    /// tests, and what ran outside both is the run's.
    #[test]
    fn each_test_has_what_ran_while_it_did() {
        let run = Run::new();
        // `$a` false, `$b` true and `$c` true, then `$a` true and `$c` false.
        let written = Written::began("", "/copy")
            .reached(NOBODY, &[1])
            .unit(0, b'c', b"ATest", "/copy/tests/ATest.php")
            .reached(0, &[2])
            .test(1, "ATest::testA", "/copy/tests/ATest.php")
            .of(b'G', 1, b"slow\ndb")
            .reached(1, &[1, 2])
            .sums(1, &[2 + 3 + 9 + 27])
            .sums(1, &[1 + 18])
            .ended(1, 12, "passed")
            .test(2, "ATest::testB", "/copy/tests/ATest.php")
            .ended(2, 0, "skipped")
            .unit(3, b'c', b"BTest", "/copy/src/b/tests/BTest.php")
            .test(4, "BTest::testC", "/copy/src/b/tests/BTest.php")
            .reached(4, &[4])
            .ended(4, 7, "failed");
        let recorded = run.read(&[("1-a", written)], 1);
        assert_eq!(
            run.lines(&recorded),
            [
                ". ATest#<class setup> tests/ATest.php passed - setup [] [g(($a || $b) && $c);]",
                ". ATest::testA tests/ATest.php passed 12 [\"slow\", \"db\"] [f(); g(($a || $b) && $c); true false] 0=101/1 0=111/110",
                ". ATest::testB tests/ATest.php skipped 0 [] []",
                "src/b BTest::testC src/b/tests/BTest.php failed 7 [] [h();]",
                ". #<outside every test> - passed - setup [] [f();]",
            ]
        );
        assert_eq!(recorded.evidence.widths, [3]);
        let runners = recorded.outcomes.iter().map(|it| it.runner.as_str());
        assert!(runners.into_iter().all(|runner| runner == "phpunit"));
    }

    /// Of a process that died there is what it had written, and the test it
    /// was in the middle of failed.
    #[test]
    fn a_process_that_dies_leaves_what_it_had_written() {
        let run = Run::new();
        let whole = Written::began("", "/copy")
            .test(0, "ATest::testA", "/copy/tests/ATest.php")
            .reached(0, &[1]);
        let long = whole.0.len();
        let last = Written(whole.0).reached(0, &[2]);
        for cut in long + 1..last.0.len() {
            let recorded = run.read(&[("1-a", Written(last.0[..cut].to_vec()))], 139);
            assert_eq!(
                run.lines(&recorded),
                [". ATest::testA tests/ATest.php failed - [] [f();]"],
                "{cut}"
            );
        }
    }

    /// A process says last that it ended. The run says of those that did not
    /// that what they ran is not all known, and which tests that was during.
    #[test]
    fn a_process_that_never_said_that_it_ended_is_told_of() {
        let run = Run::new();
        let of = |processes: Vec<(&str, Written)>| {
            let limitation = run.read(&processes, 0).limitation?;
            assert_eq!(limitation["file"], "src/a.php");
            assert_eq!(limitation["id"], "php-process-did-not-report");
            let reason = limitation["reason"].as_str().unwrap();
            let told = reason.split_once(", so what only they ran").unwrap().0;
            Some(told.to_owned())
        };
        let file = "/copy/tests/ATest.php";
        let whole = || {
            Written::began("", "/copy")
                .unit(0, b'c', b"ATest", file)
                .test(1, "ATest::testA", file)
                .ended(1, 1, "passed")
        };
        let child = |credit: &str| Written::began(credit, "/copy").reached(NOBODY, &[1]);
        let last = |written: Written| written.frame(b'Z', b"");
        assert_eq!(of(vec![("1-a", last(whole()))]), None);
        assert_eq!(
            of(vec![("2-b", last(child("1-a:1")))]),
            None,
            "one of another's"
        );
        assert_eq!(
            of(vec![("2-b", child("1-a:1"))]).unwrap(),
            "1 PHP process(es) ended without reporting (during ATest::testA)"
        );
        // One that could not become another program goes on after it said so.
        assert_eq!(
            of(vec![("2-b", last(child("1-a:1")).reached(NOBODY, &[2]))]).unwrap(),
            "1 PHP process(es) ended without reporting (during ATest::testA)"
        );
        let cut = whole().test(2, "ATest::testB", file);
        assert_eq!(
            of(vec![
                ("1-a", cut),
                ("2-b", last(child("1-a:1"))),
                ("3-c", child("")),
                ("4-d", child("9-z:1")),
                ("5-e", child("1-a:9")),
            ])
            .unwrap(),
            "4 PHP process(es) ended without reporting (during ATest::testB, no test)"
        );
    }

    /// What a process did for a test of another's is that test's, and what
    /// one did for nobody's is the run's.
    #[test]
    fn a_process_does_the_work_of_the_test_that_started_it() {
        let run = Run::new();
        let parent = Written::began("", "/copy")
            .test(0, "ATest::testA", "/copy/tests/ATest.php")
            .ended(0, 1, "passed");
        let recorded = run.read(
            &[
                ("1-a", parent),
                (
                    "2-b",
                    Written::began("1-a:0", "/copy").reached(NOBODY, &[1]),
                ),
                // A fork that goes on to the end of its parent's test: the
                // parent says how that ended.
                (
                    "3-c",
                    Written::began("1-a:0", "/copy")
                        .reached(0, &[2])
                        .of(b'G', 0, b"none")
                        .ended(0, 9, "failed"),
                ),
                (
                    "4-d",
                    Written::began("1-a:7", "/copy").reached(NOBODY, &[4]),
                ),
                (
                    "5-e",
                    Written::began("9-z:0", "/copy").reached(NOBODY, &[4]),
                ),
                ("6-f", Written::began("1-a", "/copy").reached(NOBODY, &[4])),
                (
                    "7-g",
                    Written::began("1-a:x", "/copy").reached(NOBODY, &[4]),
                ),
                ("8-h", Written::default()),
            ],
            0,
        );
        assert_eq!(
            run.lines(&recorded),
            [
                ". ATest::testA tests/ATest.php passed 1 [] [f(); g(($a || $b) && $c);]",
                ". #<outside every test> - passed - setup [] [h();]",
            ]
        );
    }

    /// One that ran more than once is one test, which failed if it did once.
    #[test]
    fn a_test_that_ran_again_is_the_same_test() {
        let run = Run::new();
        let file = "/copy/tests/ATest.php";
        let one = Written::began("", "/copy")
            .unit(0, b'c', b"ATest", file)
            .reached(0, &[1])
            .test(1, "ATest::testA", file)
            .reached(1, &[1])
            .ended(1, 5, "failed")
            .test(2, "ATest::testA", file)
            .reached(2, &[2])
            .sums(2, &[8])
            .ended(2, 6, "passed")
            .test(3, "ATest::testB", file)
            .ended(3, 1, "passed");
        let two = Written::began("", "/copy")
            .unit(0, b'c', b"ATest", file)
            .reached(0, &[2])
            .test(1, "ATest::testB", file);
        let recorded = run.read(&[("1-a", one), ("2-b", two)], 1);
        assert_eq!(
            run.lines(&recorded),
            [
                ". ATest#<class setup> tests/ATest.php passed - setup [] [f(); g(($a || $b) && $c);]",
                ". ATest::testA tests/ATest.php failed 11 [] [f(); g(($a || $b) && $c); false] 0=11/0",
                ". ATest::testB tests/ATest.php failed 1 [] []",
            ]
        );
    }

    /// An attempt that another followed is no test of its own, and leaves
    /// nothing of what it and the processes it started reached.
    #[test]
    fn a_test_that_is_tried_again_is_what_the_last_attempt_was() {
        let run = Run::new();
        let file = "/copy/tests/ATest.php";
        let one = Written::began("", "/copy")
            .test(0, "ATest::testA", file)
            .reached(0, &[1])
            .ended(0, 5, "retried")
            .test(1, "ATest::testA", file)
            .reached(1, &[2])
            .ended(1, 6, "passed");
        let started = Written::began("1-a:0", "/copy").reached(NOBODY, &[1]);
        let recorded = run.read(&[("1-a", one), ("2-b", started)], 0);
        assert_eq!(
            run.lines(&recorded),
            [". ATest::testA tests/ATest.php passed 6 [] [g(($a || $b) && $c);]"]
        );
    }

    /// A test's name is the project's and in one line, whatever its data set
    /// is called. A `.phpt` file has no name but its own.
    #[test]
    fn a_name_is_one_a_report_can_hold() {
        let run = Run::new();
        let written = Written::began("", "/copy")
            .unit(
                0,
                b't',
                b"ATest::testA with data set \"/copy/a\nb\xff\"",
                "/copy/A.php",
            )
            .ended(0, 0, "passed")
            .unit(1, b't', b"", "/copy/tests/b.phpt")
            .ended(1, 0, "passed")
            .test(2, "eval::d", "/elsewhere/C.php")
            .ended(2, 0, "passed");
        let recorded = run.read(&[("1-a", written)], 0);
        assert_eq!(
            run.lines(&recorded),
            [
                ". ATest::testA with data set \"/home/a\\nb\u{fffd}\" A.php passed 0 [] []",
                ". tests/b.phpt tests/b.phpt passed 0 [] []",
                ". eval::d - passed 0 [] []",
            ]
        );
    }

    /// Windows calls the copy by a drive and with backslashes, and both sides
    /// of a path by the same.
    #[test]
    fn a_path_with_backslashes_is_the_project_s() {
        let run = Run::new();
        let written = Written::began("", "C:\\copy")
            .test(0, "ATest::testA", "C:\\copy\\src\\b\\ATest.php")
            .ended(0, 0, "passed");
        assert_eq!(
            run.lines(&run.read(&[("1-a", written)], 0)),
            ["src/b ATest::testA src/b/ATest.php passed 0 [] []"]
        );
    }

    /// A test that is a file has no name but the file's.
    #[test]
    fn a_test_without_a_name_is_called_by_its_file() {
        let directory = tempfile::tempdir().unwrap();
        let files = discover_php_files(directory.path(), "phpunit", false).unwrap();
        let called = identity(&files, &[], "/copy", "", "/copy/tests/a.phpt");
        assert_eq!(called.1, "tests/a.phpt");
    }

    /// Pest runs PHPUnit's classes too, so where one test is Pest's the
    /// runner is Pest.
    #[test]
    fn a_run_with_a_test_of_pest_s_is_pest_s() {
        let run = Run::new();
        let written = Written::began("", "/copy")
            .test(0, "ATest::testA", "/copy/tests/ATest.php")
            .ended(0, 0, "passed")
            .unit(1, b'p', b"it works", "/copy/tests/Works.php")
            .ended(1, 0, "passed");
        let recorded = run.read(&[("1-a", written)], 0);
        let runners = recorded.outcomes.iter().map(|it| it.runner.as_str());
        assert_eq!(runners.collect::<Vec<_>>(), ["pest", "pest"]);
    }

    /// Where no test was told of, all there is ran outside of them: what did
    /// in a command that failed is no proof that anything works.
    #[test]
    fn what_ran_in_a_command_that_failed_proves_nothing() {
        let run = Run::new();
        let written = || Written::began("", "/copy").reached(NOBODY, &[1]);
        let status = |processes: &[(&str, Written)], exit_code| {
            let recorded = run.read(processes, exit_code);
            recorded.evidence.tests.last().unwrap().status.clone()
        };
        assert_eq!(status(&[("1-a", written())], 0), "passed");
        assert_eq!(status(&[("1-a", written())], 2), "failed");
        let test = written().test(0, "ATest::testA", "/copy/a.php");
        assert_eq!(status(&[("1-a", test)], 2), "passed");
        // Nothing at all is no record.
        let nothing = run.read(&[("1-a", Written::began("", "/copy"))], 0);
        assert!(nothing.evidence.tests.is_empty());
    }

    /// What no process of this run could have written says nothing.
    #[test]
    fn frames_that_say_nothing_are_passed_over() {
        let run = Run::new();
        let name = |length: u32| [&0u32.to_le_bytes()[..], &length.to_le_bytes()].concat();
        let written = Written::began("", "/copy")
            .frame(b'H', b"ab")
            .frame(b'T', b"abcd")
            .frame(b'T', &name(9))
            .frame(b'T', &name(0))
            .reached(NOBODY, &[0, 900])
            .reached(NOBODY, &[])
            .sums(NOBODY, &[9000])
            .sums(NOBODY, &[])
            .test(5, "ATest::testA", "/copy/a.php")
            .of(b'E', 5, b"ab")
            .of(b'H', 5, b"abc");
        assert_eq!(
            run.lines(&run.read(&[("1-a", written)], 0)),
            [". ATest::testA a.php failed - [] []"]
        );
    }

    /// A command that ran no PHP of the project's wrote nothing.
    #[test]
    fn no_process_is_no_test() {
        let run = Run::new();
        let recorded = run.read(&[], 0);
        assert!(recorded.outcomes.is_empty() && recorded.evidence.tests.is_empty());
        name_kinds(&mut []);
    }

    #[test]
    fn evidence_that_cannot_be_read_says_where_it_is() {
        let run = Run::new();
        run.read(&[("1-a", Written::began("", "/copy"))], 0);
        let directory = run.directory.join("evidence");
        for fault in [
            "fs.read_dir#php-evidence.read-dir",
            "fs.read_dir entry#php-evidence.read-dir",
            "fs.read#php-evidence.read",
        ] {
            let failed = crate::fault::during(fault, || {
                read_php_evidence(&directory, &run.project, &run.places, 0).map(|_| ())
            });
            let error = failed.unwrap_err();
            let named = format!("{}: ", directory.display());
            assert!(error.starts_with(&named), "{fault}: {error}");
        }
    }

    /// A test is of the kind a group of its names, or else its directory.
    #[test]
    fn a_test_s_group_or_directory_says_its_kind() {
        let run = Run::new();
        let kinds = [
            ("tests/Unit/A.php", "", "unit"),
            ("tests/Feature/A.php", "", "integration"),
            ("tests/Functional/A.php", "", "integration"),
            ("tests/Browser/A.php", "", "e2e"),
            ("tests/Acceptance/A.php", "", "e2e"),
            ("tests/Unit/B.php", "integration", "integration"),
        ];
        let mut written = Written::began("", "/copy");
        for (number, (file, group, _)) in (0..).zip(kinds) {
            written = written.test(number, file, &format!("/copy/{file}"));
            if !group.is_empty() {
                written = written.of(b'G', number, group.as_bytes());
            }
            written = written.ended(number, 0, "passed");
        }
        let recorded = run.read(&[("1-a", written)], 0);
        let mut run =
            crate::owned_evidence::build_frontend_run(crate::owned_evidence::OwnedRunInputs {
                declaration: php_declaration(),
                manifest: &run.project.manifest,
                probes: &run.project.probes,
                evidence: &recorded.evidence,
                outcomes: &recorded.outcomes,
                run_id: "run",
                generated_at: "2026-01-01T00:00:00.000Z",
                test_exit_code: 0,
                coverage_model: php_coverage_model(),
            });
        name_kinds(&mut run.request.raw_results);
        crate::frontend_protocol::validate_frontend_report_request(&run.declaration, &run.request)
            .unwrap();
        let named = run.request.raw_results.iter();
        let named = named.map(|result| (result.test.as_str(), result.provenance.kind.as_str()));
        let expected = kinds.map(|(file, _, kind)| (file, kind));
        for pair in named {
            assert!(expected.contains(&pair), "{pair:?}");
        }
        assert_eq!(run.request.raw_results.len(), kinds.len());
    }
}
