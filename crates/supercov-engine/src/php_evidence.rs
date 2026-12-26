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
    ARM_TAKEN, OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, PackedVector, ended,
    exact_per_test, owned_attribution_limitations, read_ends,
};
use crate::php_project::{PhpNumbers, PreparedPhpProject};

/// What a test class's own work is called, after its name: its set-up, and
/// what else runs between its tests.
const CLASS_SETUP: &str = "#<class setup>";

/// What ran before the tests and between their classes.
const OUTSIDE: &str = "#<outside every test>";

/// Directories that PHP projects keep tests of one kind in: Laravel has its
/// tests of whole requests in `Feature` and those in a browser in `Browser`,
/// and Symfony and Codeception theirs in `Functional` and `Acceptance`.
const KINDS: &[(&str, &str)] = &[
    ("acceptance", "e2e"),
    ("browser", "e2e"),
    ("feature", "integration"),
    ("functional", "integration"),
];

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
        frontend_version: "php-owned-v1".into(),
        language: "php".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: vec![runner("phpunit"), runner("pest")],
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
    probes: BTreeMap<u32, u32>,
    vectors: BTreeSet<(u32, u64)>,
}

impl Reached {
    fn is_empty(&self) -> bool {
        self.probes.is_empty()
    }

    fn add(&mut self, other: Self) {
        for (probe, bits) in other.probes {
            *self.probes.entry(probe).or_default() |= bits;
        }
        self.vectors.extend(other.vectors);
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
    for (kind, content) in frames(bytes) {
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
        let reached = unit.map_or(&mut process.rest, |unit| &mut unit.reached);
        if kind == b'H' {
            for number in content.as_chunks::<4>().0 {
                for probe in numbers.proven_by(u32::from_le_bytes(*number)) {
                    reached.probes.insert(*probe, 1);
                }
            }
            continue;
        }
        for number in content.as_chunks::<8>().0 {
            let number = u64::from_le_bytes(*number);
            if let Some(range) = numbers.range_of(number) {
                let vector = range.vector(number);
                reached.vectors.insert((range.decision, vector));
                reached.probes.insert(range.arm(number) as u32, ARM_TAKEN);
            }
        }
    }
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
    Ok(assemble(processes, project, exit_code))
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
        unit.map_or(&mut outside, |unit| &mut unit.reached)
            .add(rest);
    }
    let units = processes
        .into_values()
        .flat_map(|process| process.units.into_values())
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
    PhpRecorded { evidence, outcomes }
}
