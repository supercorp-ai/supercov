//! Reading what .NET processes wrote: which test reached which probes.
//!
//! Every process leaves a file of its own, made of frames: a letter, a
//! length, and as many bytes. A test's is written as the test ends, so a
//! process that is ended leaves all but what it was in the middle of
//! (`runtime/csharp/runtime/Supercov.cs`).

use std::collections::BTreeMap;
use std::path::Path;

use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::csharp_map::Measured;
use crate::fault_fs as fs;
use crate::owned_evidence::{
    OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, ended, exact_per_test,
    owned_attribution_limitations, read_ends,
};

/// What a group of tests does itself is called, after the group's name: its
/// fixtures, and what else runs between its tests.
const GROUP_SETUP: &str = "#<fixture setup>";

/// What ran outside every test and every group.
const OUTSIDE: &str = "#<outside every test>";

/// How .NET's test frameworks attribute what they record.
pub fn csharp_declaration() -> FrontendRunDeclaration {
    let runner = |name: &str| {
        let mut limitations = owned_attribution_limitations(name);
        limitations.push(FrontendLimitation {
            id: format!("{name}-shared-setup"),
            scopes: vec![FrontendLimitationScope::Test],
            reason: "what runs once for several tests (a fixture, a source of test data, a static constructor) is recorded for the run, or for the test that came first, and not for each test that relies on it".into(),
        });
        FrontendRunnerDeclaration {
            runner: name.into(),
            // Which test a probe is of follows the flow of execution.
            execution_model: ExecutionModel::ParallelContextPropagated,
            attribution: exact_per_test(),
            limitations,
        }
    };
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-csharp".into(),
        frontend_version: "csharp-owned-v1".into(),
        language: "csharp".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: vec![runner("xunit"), runner("nunit"), runner("mstest")],
        structural_limitations: Vec::new(),
    }
}

/// What a C# run's numbers mean.
pub fn csharp_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "csharp".into(),
        variant: "csharp-owned-probes-v1".into(),
        name: "supercov-csharp-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the project's own C# sources was observed; explicit manifest limitations identify unmeasured C# surfaces.".into(),
        measured: vec![
            "owned C# statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for the tests xUnit, NUnit and MSTest run, those that run at the same time too".into(),
        ],
        not_measured: vec![
            "generated code, Razor views, installed packages, F# and Visual Basic".into(),
            "projects the test command does not build, and code marked [ExcludeFromCodeCoverage]".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// As many bytes as the number before them says, and what is after them.
fn sized(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bytes.split_first_chunk::<4>()?;
    rest.split_at_checked(u32::from_le_bytes(*length) as usize)
}

/// Text with its length before it, and what is after it.
fn text(bytes: &[u8]) -> Option<(String, &[u8])> {
    let (text, rest) = sized(bytes)?;
    Some((String::from_utf8_lossy(text).into_owned(), rest))
}

/// Text as a report can hold it, whose names have no line breaks in them: a
/// test's name can have any argument in it.
fn legible(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() {
            written.extend(character.escape_default());
        } else {
            written.push(character);
        }
    }
    written
}

/// What every frame ends with: how a test ended, how many milliseconds it
/// took, and the probes reached, in order.
struct End {
    status: &'static str,
    milliseconds: u64,
    probes: Vec<u32>,
}

impl End {
    fn read(bytes: &[u8]) -> Option<Self> {
        let (status, rest) = bytes.split_first()?;
        let (microseconds, rest) = rest.split_first_chunk::<8>()?;
        Some(Self {
            status: match status {
                0 => "failed",
                1 => "passed",
                _ => "skipped",
            },
            milliseconds: u64::from_le_bytes(*microseconds).div_ceil(1000),
            probes: probes(rest),
        })
    }
}

/// How many probes are between each that was reached and the one before it, in
/// groups of seven bits with the lowest first.
fn probes(bytes: &[u8]) -> Vec<u32> {
    let mut probes = Vec::new();
    let (mut next, mut gap, mut shift) = (0_u32, 0_u32, 0);
    for byte in bytes {
        gap |= u32::from(byte & 127).wrapping_shl(shift);
        shift += 7;
        if *byte < 128 {
            let probe = next.wrapping_add(gap);
            probes.push(probe);
            (next, gap, shift) = (probe.wrapping_add(1), 0, 0);
        }
    }
    probes
}

/// All the probes of several lists, in order and each once.
fn union(lists: &[Vec<u32>]) -> Vec<u32> {
    let mut all = lists.concat();
    all.sort_unstable();
    all.dedup();
    all
}

/// What the run has to say of a test, of a group's own work, or of what ran
/// outside both.
#[derive(Default)]
struct Record {
    /// Its class and its method.
    case: (String, String),
    runner: String,
    tags: Vec<String>,
    setup: bool,
    /// Whether it ran at the same time as others that share their probes with
    /// it: nobody can say which are its own.
    mixed: bool,
    status: &'static str,
    milliseconds: Option<u64>,
    probes: Vec<u32>,
}

impl Record {
    /// What something other than a test did.
    fn setup(failed: bool, probes: Vec<u32>) -> Self {
        Self {
            setup: true,
            status: if failed { "failed" } else { "passed" },
            probes,
            ..Self::default()
        }
    }

    /// The same test in another process, as one for another framework is: it
    /// passed where it did so in each.
    fn elsewhere(&mut self, other: Self) {
        self.probes = union(&[std::mem::take(&mut self.probes), other.probes]);
        self.mixed |= other.mixed;
        if ended(other.status) > ended(self.status) {
            self.status = other.status;
        }
        if let Some(milliseconds) = other.milliseconds {
            *self.milliseconds.get_or_insert_default() += milliseconds;
        }
    }

    /// The same test in the same process: tried again after it failed, or
    /// repeated for good measure. How it ended last is how it ended.
    fn again(&mut self, mut other: Self) {
        if other.status == self.status {
            other.probes = union(&[std::mem::take(&mut self.probes), other.probes]);
        }
        other.mixed |= self.mixed;
        *self = other;
    }
}

/// A test, by the assembly it is in and its name.
type Identity = (String, String);

/// Records in the order they came in.
#[derive(Default)]
struct Records {
    all: Vec<(Identity, Record)>,
    places: BTreeMap<Identity, usize>,
}

impl Records {
    fn put(&mut self, identity: Identity, record: Record, known: fn(&mut Record, Record)) {
        let next = self.all.len();
        let place = *self.places.entry(identity.clone()).or_insert(next);
        match self.all.get_mut(place) {
            Some((_, first)) => known(first, record),
            None => self.all.push((identity, record)),
        }
    }
}

/// What one process wrote.
#[derive(Default)]
struct Process {
    records: Records,
    /// Of each group of tests, whether one of them passed.
    groups: BTreeMap<Identity, bool>,
    outside: Vec<Vec<u32>>,
}

impl Process {
    fn read(mut bytes: &[u8]) -> Self {
        let mut process = Self::default();
        // A frame that is cut short is one its process did not finish.
        while let Some((kind, rest)) = bytes.split_first()
            && let Some((content, rest)) = sized(rest)
        {
            process.take(*kind, content);
            bytes = rest;
        }
        process
    }

    /// A test's frame (`T`) comes as the test ends, a group's (`G`) after
    /// those of its tests, and what ran outside them (`O`) when it is known.
    fn take(&mut self, kind: u8, content: &[u8]) -> Option<()> {
        if kind == b'O' {
            self.outside.push(End::read(content)?.probes);
            return Some(());
        }
        let (package, rest) = text(content)?;
        let (group, rest) = text(rest)?;
        let of = (package.clone(), group);
        if kind == b'G' {
            // Where every test of a group failed, what the group did is no
            // evidence that it works.
            let failed = self.groups.get(&of) == Some(&false);
            let record = Record::setup(failed, End::read(rest)?.probes);
            let identity = (package, legible(&of.1) + GROUP_SETUP);
            self.records.put(identity, record, Record::again);
            return Some(());
        }
        let (name, rest) = text(rest)?;
        let (class, rest) = text(rest)?;
        let (method, rest) = text(rest)?;
        let (runner, rest) = text(rest)?;
        let (tags, rest) = text(rest)?;
        let (mixed, rest) = text(rest)?;
        let end = End::read(rest)?;
        *self.groups.entry(of).or_default() |= end.status != "failed";
        let record = Record {
            case: (class, method),
            runner,
            tags: tags.lines().map(legible).collect(),
            setup: false,
            mixed: !mixed.is_empty(),
            status: end.status,
            milliseconds: Some(end.milliseconds),
            probes: end.probes,
        };
        let identity = (package, legible(&name));
        self.records.put(identity, record, Record::again);
        Some(())
    }

    fn probes(&self) -> impl Iterator<Item = &Vec<u32>> {
        let records = self.records.all.iter();
        records
            .map(|(_, record)| &record.probes)
            .chain(&self.outside)
    }
}

/// What the processes of a run wrote, each's by itself.
pub(crate) struct Recorded {
    processes: Vec<Process>,
    /// Of every probe, whether any process reached it.
    pub(crate) reached: Vec<bool>,
}

pub(crate) fn read_csharp_evidence(directory: &Path) -> Result<Recorded, String> {
    let unreadable = |error| format!("{}: {error}", directory.display());
    // fault-site: csharp-evidence.read-dir
    let mut paths = fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(unreadable)?;
    paths.sort();
    let processes = crate::threads::parallel_map(&paths, |path| {
        // fault-site: csharp-evidence.read
        fs::read(path).map(|bytes| Process::read(&bytes))
    });
    let processes = processes
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)?;
    let mut reached = Vec::new();
    for probes in processes.iter().flat_map(Process::probes) {
        let length = probes.last().map_or(0, |last| *last as usize + 1);
        if reached.len() < length {
            reached.resize(length, false);
        }
        for probe in probes {
            reached[*probe as usize] = true;
        }
    }
    Ok(Recorded { processes, reached })
}

/// What a run recorded, and what its report calls each test.
pub(crate) struct CSharpRecorded {
    pub(crate) evidence: OwnedEvidence,
    pub(crate) outcomes: Vec<OwnedTestOutcome>,
}

/// Says what kind each test is of: the one a category of its names, or else
/// its project's or its directory's name.
pub(crate) fn name_kinds(results: &mut [RawTestResult]) {
    for result in results {
        let tags = &result.provenance.tags;
        let kind = crate::test_kind::with_tags(result.test_file.as_deref(), tags);
        result.provenance.kind = kind.into();
    }
}

impl Recorded {
    /// Puts together what the processes recorded: `exit_code` is how the
    /// command that started them ended.
    pub(crate) fn assemble(self, measured: &Measured, exit_code: i32) -> CSharpRecorded {
        let mut records = Records::default();
        let mut outside = Vec::new();
        for process in self.processes {
            outside.extend(process.outside);
            for (identity, record) in process.records.all {
                records.put(identity, record, Record::elsewhere);
            }
        }
        // What tests did together, the run did.
        for (_, record) in &mut records.all {
            if record.mixed && record.status == "passed" {
                outside.push(std::mem::take(&mut record.probes));
            }
        }
        let outside = union(&outside);
        if !outside.is_empty() {
            // Where no test was told of, all of the run is here, and what ran
            // in a run that failed is no evidence that anything works.
            let failed = exit_code != 0 && records.all.is_empty();
            let identity = (".".to_owned(), OUTSIDE.to_owned());
            let record = Record::setup(failed, outside);
            records.all.push((identity, record));
        }
        let (tests, outcomes) = records
            .all
            .into_iter()
            .map(|((package, name), record)| {
                let (class, method) = &record.case;
                let outcome = OwnedTestOutcome {
                    name: name.clone(),
                    file: measured.file_of(&package, class, method).map(str::to_owned),
                    package: package.clone(),
                    status: record.status.to_owned(),
                    runner: record.runner.clone(),
                    attributed: !record.mixed,
                    setup: record.setup,
                };
                let probes = record.probes.into_iter().map(|probe| (probe, 1));
                let test = OwnedTestEvidence {
                    name,
                    package,
                    status: record.status.to_owned(),
                    duration_ms: record.milliseconds,
                    runner: record.runner,
                    tags: record.tags,
                    unattributed: record.mixed,
                    probes: probes.collect(),
                    vectors: Vec::new(),
                };
                (test, outcome)
            })
            .unzip();
        let mut evidence = OwnedEvidence {
            global: Vec::new(),
            tests,
            widths: measured.widths.clone(),
            decision_vectors: Vec::new(),
        };
        read_ends(&mut evidence, &measured.probes);
        CSharpRecorded { evidence, outcomes }
    }
}
