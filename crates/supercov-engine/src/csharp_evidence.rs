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
    fn setup(probes: Vec<u32>) -> Self {
        Self {
            setup: true,
            status: "passed",
            probes,
            ..Self::default()
        }
    }

    /// The same test once more: it ran what it ran in any of its attempts.
    fn and(&mut self, other: Self) {
        self.probes = union(&[std::mem::take(&mut self.probes), other.probes]);
        self.mixed |= other.mixed;
        if let Some(milliseconds) = other.milliseconds {
            *self.milliseconds.get_or_insert_default() += milliseconds;
        }
    }

    /// The same test in another process, as one for another framework is: it
    /// passed where it did so in each.
    fn elsewhere(&mut self, other: Self) {
        if ended(other.status) > ended(self.status) {
            self.status = other.status;
        }
        self.and(other);
    }

    /// The same test in the same process: tried again after it failed, or
    /// repeated for good measure. How it ended last is how it ended.
    fn again(&mut self, other: Self) {
        self.status = other.status;
        self.and(other);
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

    /// What ran most of the tests.
    fn most(&self) -> String {
        let mut runners = BTreeMap::<&str, usize>::new();
        for (_, record) in &self.all {
            *runners.entry(&record.runner).or_default() += 1;
        }
        let most = runners.into_iter().max_by_key(|(_, tests)| *tests);
        most.map(|(runner, _)| runner.to_owned())
            .unwrap_or_default()
    }
}

/// What one process wrote.
#[derive(Default)]
struct Process {
    records: Records,
    /// Of each group of tests, whether one of them passed, and what ran them.
    groups: BTreeMap<Identity, (bool, String)>,
    /// The group of each record that is one's own work.
    setups: Vec<(Identity, Identity)>,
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
        for (identity, group) in std::mem::take(&mut process.setups) {
            let Some((works, runner)) = process.groups.get(&group) else {
                continue;
            };
            let record = &mut process.records.all[process.records.places[&identity]].1;
            record.runner.clone_from(runner);
            // Where every test of a group failed, what the group did is no
            // evidence that it works.
            if !works {
                record.status = "failed";
            }
        }
        process
    }

    /// A test's frame (`T`) comes as the test ends, a group's (`G`) before
    /// those of its tests, after them or both, and what ran outside them (`O`)
    /// when it is known.
    fn take(&mut self, kind: u8, content: &[u8]) -> Option<()> {
        if kind == b'O' {
            self.outside.push(End::read(content)?.probes);
            return Some(());
        }
        let (package, rest) = text(content)?;
        let (group, rest) = text(rest)?;
        let of = (package.clone(), group);
        if kind == b'G' {
            let record = Record::setup(End::read(rest)?.probes);
            let identity = (package, legible(&of.1) + GROUP_SETUP);
            self.setups.push((identity.clone(), of));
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
        let group = self.groups.entry(of).or_default();
        group.0 |= end.status != "failed";
        group.1.clone_from(&runner);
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
    results.iter_mut().for_each(|result| {
        let tags = &result.provenance.tags;
        let kind = crate::test_kind::with_tags(result.test_file.as_deref(), tags);
        result.provenance.kind = kind.into();
    });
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
        let mut outside = union(&outside);
        // A program beside the product has probes too, and proves nothing.
        outside.retain(|probe| measured.probes.contains_key(&u64::from(*probe)));
        if !outside.is_empty() {
            // Where no test was told of, all of the run is here, and what ran
            // in a run that failed is no evidence that anything works.
            let failed = exit_code != 0 && records.all.is_empty();
            let identity = (".".to_owned(), OUTSIDE.to_owned());
            let mut record = Record::setup(outside);
            record.runner = records.most();
            if failed {
                record.status = "failed";
            }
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
                let second = |probe: &u32| measured.both.get(probe).copied();
                let more = record.probes.iter().filter_map(second);
                let more = more.collect::<Vec<_>>();
                let probes = record.probes.into_iter().chain(more);
                let probes = probes.map(|probe| (probe, 1));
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::csharp_map::{Build, measured};
    use crate::csharp_project::CSharpFiles;
    use crate::test_directory::TestDirectory;

    fn directory() -> TestDirectory {
        TestDirectory::adopt(tempfile::tempdir().unwrap().keep())
    }

    /// A frame as `runtime/csharp/runtime/Supercov.cs` writes it: `probes` is
    /// the gap before each probe, in the bytes it is written with.
    fn frame(kind: u8, names: &[&str], status: u8, microseconds: u64, probes: &[u8]) -> Vec<u8> {
        let mut content = Vec::new();
        for name in names {
            content.extend((name.len() as u32).to_le_bytes());
            content.extend(name.as_bytes());
        }
        content.push(status);
        content.extend(microseconds.to_le_bytes());
        content.extend(probes);
        let mut frame = vec![kind];
        frame.extend((content.len() as u32).to_le_bytes());
        frame.extend(content);
        frame
    }

    fn test(name: &str, status: u8, probes: &[u8]) -> Vec<u8> {
        let names = [
            "Tests",
            "Group",
            name,
            "Class",
            "Method",
            "xunit",
            "slow\nsize=1",
            "",
        ];
        frame(b'T', &names, status, 1_500, probes)
    }

    /// The same, of a test that ran along with others of its group.
    fn beside_others(name: &str, status: u8, probes: &[u8]) -> Vec<u8> {
        let names = [
            "Tests", "Group", name, "Class", "Method", "xunit", "", "mixed",
        ];
        frame(b'T', &names, status, 0, probes)
    }

    /// A project of one file, in which each of the first 256 probes stands
    /// for a statement.
    fn project() -> Measured {
        let copy = directory();
        let path = copy.join("M.cs");
        std::fs::write(&path, "x".repeat(256)).unwrap();
        let statements = (0..256).map(|probe| json!([probe, probe, probe + 1]));
        let build = json!({
            "project": copy.join("M.csproj"),
            "framework": "net8.0",
            "assembly": "M",
            "tests": false,
            "unmeasured": [],
            "untold": [],
            "files": [{
                "path": path,
                "functions": [],
                "statements": Vec::from_iter(statements),
                "branches": [],
                "decisions": [],
                "limitations": [],
            }],
            "cases": [],
        });
        let builds = [serde_json::from_value::<Build>(build).unwrap()];
        let files = CSharpFiles {
            sources: vec!["M.cs".into()],
            ..CSharpFiles::default()
        };
        measured(&copy, &builds, &[], files, None, &BTreeMap::new()).unwrap()
    }

    /// What a run has to say whose processes wrote `files`: of each test its
    /// name, how it ended, how long it took and what it reached.
    fn told(files: &[Vec<Vec<u8>>], exit_code: i32) -> Vec<String> {
        let run = directory();
        for (index, frames) in files.iter().enumerate() {
            std::fs::write(run.join(index.to_string()), frames.concat()).unwrap();
        }
        let recorded = read_csharp_evidence(&run).unwrap();
        let recorded = recorded.assemble(&project(), exit_code);
        let tests = recorded.evidence.tests.iter().zip(&recorded.outcomes);
        tests
            .map(|(test, outcome)| {
                assert_eq!((&test.name, &test.status), (&outcome.name, &outcome.status));
                assert_eq!(test.unattributed, !outcome.attributed);
                let kind = if outcome.setup { "setup" } else { "test" };
                let time = test.duration_ms.map(|time| format!(" {time} ms"));
                let probes = Vec::from_iter(test.probes.keys());
                format!(
                    "{kind} {}/{} {}{} {probes:?}",
                    test.package,
                    test.name,
                    test.status,
                    time.unwrap_or_default()
                )
            })
            .collect()
    }

    /// A probe is written as how many are between it and the one before, in
    /// as many bytes as that takes.
    #[test]
    fn every_test_has_what_it_reached() {
        let files = [vec![
            test("First", 1, &[0, 0, 2]),
            test("Second", 0, &[200, 1]),
            test("Third", 2, &[]),
            frame(b'O', &[], 0, 0, &[3]),
        ]];
        assert_eq!(
            told(&files, 0),
            [
                "test Tests/First passed 2 ms [0, 1, 4]",
                "test Tests/Second failed 2 ms [200]",
                "test Tests/Third skipped 2 ms []",
                "setup ./#<outside every test> passed [3]",
            ]
        );
    }

    /// In one process a test runs again because it failed, or to be sure: it
    /// ended as it ended last. In another it is the same test for another
    /// framework, and passed where it did in both.
    #[test]
    fn a_test_that_runs_more_than_once_is_one() {
        let files = [
            vec![
                test("Retried", 0, &[0]),
                test("Retried", 1, &[1]),
                test("Repeated", 1, &[2]),
                test("Repeated", 1, &[3]),
                test("Elsewhere", 1, &[4]),
                test("Failing", 0, &[5]),
            ],
            vec![test("Elsewhere", 0, &[6]), test("Failing", 1, &[7])],
        ];
        assert_eq!(
            told(&files, 1),
            [
                "test Tests/Retried passed 4 ms [0, 1]",
                "test Tests/Repeated passed 4 ms [2, 3]",
                "test Tests/Elsewhere failed 4 ms [4, 6]",
                "test Tests/Failing failed 4 ms [5, 7]",
            ]
        );
    }

    /// What a fixture does is its group's. Where every test of the group
    /// failed, that is no evidence that it works.
    #[test]
    fn a_group_s_own_work_is_beside_its_tests() {
        let group = |probes: &[u8]| frame(b'G', &["Tests", "Group"], 0, 0, probes);
        assert_eq!(
            told(&[vec![test("A", 0, &[0]), group(&[1])]], 1)[1],
            "setup Tests/Group#<fixture setup> failed [1]"
        );
        let files = [vec![test("A", 0, &[0]), test("B", 1, &[0]), group(&[1])]];
        assert_eq!(
            told(&files, 1)[2],
            "setup Tests/Group#<fixture setup> passed [1]"
        );
        // It does some before its tests and some after them, and need have no
        // name.
        let unnamed = frame(b'G', &["Tests", ""], 0, 0, &[3]);
        let files = [vec![group(&[1]), test("A", 1, &[0]), group(&[2]), unnamed]];
        assert_eq!(
            told(&files, 0),
            [
                "setup Tests/Group#<fixture setup> passed [1, 2]",
                "test Tests/A passed 2 ms [0]",
                "setup Tests/#<fixture setup> passed [3]",
            ]
        );
        // Its tests are another process's, or were never told of.
        assert_eq!(
            told(&[vec![group(&[1])]], 0),
            ["setup Tests/Group#<fixture setup> passed [1]"]
        );
    }

    /// What is no test's is listed with the tests of one framework: those of
    /// its group, or most of them.
    #[test]
    fn what_is_no_test_s_is_listed_with_the_tests_beside_it() {
        let by = |runner: &str, group: &str, name: &str| {
            let names = ["Tests", group, name, "", "", runner, "", ""];
            frame(b'T', &names, 1, 0, &[])
        };
        let run = directory();
        let frames = [
            by("xunit", "One", "A"),
            frame(b'G', &["Tests", "Two"], 0, 0, &[1]),
            by("nunit", "Two", "B"),
            frame(b'G', &["Tests", "One"], 0, 0, &[1]),
            by("nunit", "Two", "C"),
            frame(b'G', &["Tests", "Three"], 0, 0, &[1]),
            frame(b'O', &[], 0, 0, &[1]),
        ];
        std::fs::write(run.join("1"), frames.concat()).unwrap();
        let recorded = read_csharp_evidence(&run).unwrap();
        let outcomes = recorded.assemble(&project(), 0).outcomes;
        let runners = outcomes.iter().filter(|outcome| outcome.setup);
        let runners = runners.map(|outcome| (outcome.name.as_str(), outcome.runner.as_str()));
        assert_eq!(
            Vec::from_iter(runners),
            [
                ("Two#<fixture setup>", "nunit"),
                ("One#<fixture setup>", "xunit"),
                ("Three#<fixture setup>", ""),
                ("#<outside every test>", "nunit"),
            ]
        );
    }

    /// Nobody can say which of the tests that share their probes reached
    /// what: the run did, by those that passed.
    #[test]
    fn what_tests_did_together_the_run_did() {
        let files = [vec![
            beside_others("A", 1, &[0]),
            beside_others("B", 0, &[1]),
            // Alone the second time, and still not told apart from the first.
            test("A", 1, &[2]),
        ]];
        assert_eq!(
            told(&files, 1),
            [
                "test Tests/A passed 2 ms []",
                "test Tests/B failed 0 ms [1]",
                "setup ./#<outside every test> passed [0, 2]",
            ]
        );
    }

    /// Where no test was told of, all of the run is its work outside them,
    /// and a run that failed proves nothing. Neither does one that reached
    /// only what is not measured: the program that tests the product.
    #[test]
    fn a_run_without_tests_counts_as_a_whole() {
        let program = [vec![frame(b'O', &[], 0, 0, &[0, 1])]];
        assert_eq!(
            told(&program, 0),
            ["setup ./#<outside every test> passed [0, 2]"]
        );
        assert_eq!(
            told(&program, 3),
            ["setup ./#<outside every test> failed [0, 2]"]
        );
        assert_eq!(told(&[], 0), [""; 0]);
        let beside = [vec![frame(b'O', &[], 0, 0, &[172, 2])]];
        assert_eq!(told(&beside, 0), [""; 0]);
    }

    /// A process that is ended leaves all but what it was in the middle of,
    /// and a test's name can have anything in it.
    #[test]
    fn a_frame_that_is_cut_short_is_left_out() {
        let whole = test("Said(text: \"a\nb\u{1}\")", 1, &[0]);
        let cut = test("Cut", 1, &[1]);
        for length in 0..cut.len() {
            let files = [vec![whole.clone(), cut[..length].to_vec()]];
            assert_eq!(
                told(&files, 0),
                [r#"test Tests/Said(text: "a\nb\u{1}") passed 2 ms [0]"#]
            );
        }
        // Whole frames whose content is not: a name longer than what is left,
        // no outcome, no time, and a probe whose last byte is missing.
        let long = [b"T\x08\0\0\0\xFF\0\0\0name".to_vec()];
        let no_outcome = [b"O\0\0\0\0".to_vec()];
        let no_time = [b"O\x01\0\0\0\x01".to_vec()];
        let no_end = [frame(b'O', &[], 0, 0, &[128])];
        for frames in [long, no_outcome, no_time, no_end] {
            assert_eq!(told(&[frames.to_vec()], 0), [""; 0]);
        }
        for whole in [cut, frame(b'G', &["Tests", "Group"], 1, 0, &[0])] {
            // Without its last byte it reached nothing, and is whole.
            for length in 0..whole.len() - 6 {
                let mut frame = vec![whole[0]];
                frame.extend((length as u32).to_le_bytes());
                frame.extend(&whole[5..5 + length]);
                assert_eq!(told(&[vec![frame]], 0), [""; 0], "{length}");
            }
        }
        assert_eq!(told(&[vec![]], 0), [""; 0]);
    }
}
