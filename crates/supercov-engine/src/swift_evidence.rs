//! Reading what the processes of a Swift run left: which test reached which
//! probes, and how each test ended.
//!
//! A process maps a file and marks in it what it reaches, so one that crashes
//! leaves all it did (`runtime/swift/package/sc.c`). XCTest's tests are told
//! of beside it. How those of Swift Testing ended, which run at the same time
//! as each other, the library itself writes for whoever asks.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;
use supercov_contracts::{
    ExecutionModel, FrontendLimitation, FrontendLimitationScope, FrontendRunDeclaration,
    FrontendRunnerDeclaration, LANGUAGE_FRONTEND_PROTOCOL_VERSION, StructuralSource,
};

use crate::coverage_report::{CoverageModelDeclaration, RawTestResult};
use crate::fault_fs as fs;
use crate::owned_evidence::{
    OwnedEvidence, OwnedTestEvidence, OwnedTestOutcome, exact_per_test,
    owned_attribution_limitations, read_ends,
};
use crate::swift_build::Package;
use crate::swift_map::Measured;

/// What ran outside every test.
const OUTSIDE: &str = "#<outside every test>";

pub(crate) const XCTEST: &str = "xctest";
pub(crate) const SWIFT_TESTING: &str = "swift-testing";

/// Earlier runs could confirm a kill with a test that failed on its own
/// even without the mutation. Check those verdicts again on the next run.
pub(crate) const SWIFT_FRONTEND_VERSION: &str = "swift-owned-v2";

/// How Swift's test frameworks attribute what they record.
pub fn swift_declaration() -> FrontendRunDeclaration {
    let runner = |name: &str| {
        let mut limitations = owned_attribution_limitations(name);
        limitations.push(FrontendLimitation {
            id: format!("{name}-shared-setup"),
            scopes: vec![FrontendLimitationScope::Test],
            reason: "what runs once for several tests (a class's own setUp, a global or static value) is recorded for the run, or for the test that came first, and not for each test that relies on it".into(),
        });
        if name == SWIFT_TESTING {
            limitations.push(FrontendLimitation {
                id: "swift-testing-other-threads".into(),
                scopes: vec![FrontendLimitationScope::Test],
                reason: "tests of Swift Testing run at the same time, and what code on a dispatch queue or a thread of its own does for one is recorded for the run".into(),
            });
        }
        FrontendRunnerDeclaration {
            runner: name.into(),
            // Which test a probe is of follows the task it runs in.
            execution_model: ExecutionModel::ParallelContextPropagated,
            attribution: exact_per_test(),
            limitations,
        }
    };
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-swift".into(),
        frontend_version: SWIFT_FRONTEND_VERSION.into(),
        language: "swift".into(),
        structural_source: StructuralSource::OwnedProbes,
        runners: vec![runner(XCTEST), runner(SWIFT_TESTING)],
        structural_limitations: Vec::new(),
    }
}

/// What a Swift run's numbers mean.
pub fn swift_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "swift".into(),
        variant: "swift-owned-probes-v1".into(),
        name: "supercov-swift-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the project's own Swift sources was observed; explicit manifest limitations identify unmeasured Swift surfaces.".into(),
        measured: vec![
            "owned Swift statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for the tests XCTest and Swift Testing run, those that run at the same time too".into(),
        ],
        not_measured: vec![
            "packages the project depends on, and C, C++ and Objective-C".into(),
            "targets the test command does not build, and code that #if leaves out".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// Text as a report can hold it, whose names have no line breaks in them.
fn legible(text: &str) -> String {
    text.chars()
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect()
}

/// What the run has to say of a test, or of what ran outside all of them.
#[derive(Debug, Default)]
pub(crate) struct Record {
    pub(crate) package: String,
    class: String,
    method: String,
    pub(crate) file: Option<String>,
    pub(crate) runner: &'static str,
    pub(crate) tags: Vec<String>,
    pub(crate) status: &'static str,
    pub(crate) milliseconds: Option<u64>,
    /// The probes of the whole run that it reached.
    pub(crate) probes: BTreeSet<usize>,
    /// The name of its file and the line it begins on, where it says so.
    pub(crate) place: Option<(String, usize)>,
}

/// What the processes of a run left, by each test's name.
#[derive(Debug, Default)]
pub(crate) struct Recorded {
    pub(crate) tests: BTreeMap<String, Record>,
    pub(crate) outside: BTreeSet<usize>,
}

impl Recorded {
    /// A test, by the name `swift test --filter` knows it by.
    pub(crate) fn test(&mut self, name: &str, runner: &'static str) -> &mut Record {
        let name = legible(name);
        self.tests.entry(name).or_insert_with_key(|name| {
            // `Module.test()`, or with the types it is in before it.
            let (package, rest) = name.split_once('.').unwrap_or((name, name));
            let (class, method) = rest.rsplit_once('/').unwrap_or(("", rest));
            Record {
                package: package.to_owned(),
                class: class.to_owned(),
                method: method.to_owned(),
                runner,
                // Nothing has said yet that it ended.
                status: "failed",
                ..Record::default()
            }
        })
    }
}

/// A test's name as `sc_test_index` was told it, and what runs it.
fn named(told: &str) -> (String, &'static str) {
    if let Some(id) = told.strip_prefix("t:") {
        return (without_place(id).to_owned(), SWIFT_TESTING);
    }
    // `-[Module.Class test]` on a Mac, and `Class.test` elsewhere.
    let told = told.trim_start_matches("x:");
    let (class, name) = told.split_once('|').unwrap_or_default();
    let name = name.trim_end_matches(']');
    let method = name
        .rsplit_once([' ', '.'])
        .map_or(name, |(_, method)| method);
    (format!("{class}/{method}"), XCTEST)
}

/// `Module.Suite/test()/File.swift:1:2` without where it is.
fn without_place(id: &str) -> &str {
    match id.rsplit_once('/') {
        Some((name, place)) if place.contains(".swift:") => name,
        _ => id,
    }
}

/// The `File.swift` and the `1` of such a name.
fn place_in(id: &str) -> Option<(String, usize)> {
    let place = id.rsplit_once('/').map_or("", |(_, place)| place);
    let mut parts = place.split(':');
    let file = parts.next().unwrap_or_default();
    let line = parts.next().and_then(|line| line.parse().ok());
    line.map(|line| (file.to_owned(), line))
}

/// The probes marked in one test's part of a file.
fn marked(mut file: &std::fs::File, start: u64, slots: usize) -> std::io::Result<Vec<usize>> {
    let mut marks = vec![0; slots];
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_exact(&mut marks))?;
    let marks = marks.into_iter().enumerate();
    let marks = marks.filter(|(_, mark)| *mark != 0_u8);
    Ok(marks.map(|(at, _)| at).collect())
}

/// How a test ended, and how many milliseconds it took.
type End = (&'static str, u64);

/// What `sc.c` begins the file of a process's probes with.
const MAGIC: u32 = 0x5343_5732;

/// What one process left: of each test its name as told, how it ended and how
/// long it took, and the probes it reached, the first being what ran outside.
#[derive(Default)]
struct Process {
    tests: Vec<(String, Option<End>, Vec<usize>)>,
}

impl Process {
    fn read(hits: &Path) -> std::io::Result<Self> {
        let mut file = std::fs::File::open(hits)?;
        let mut header = Vec::new();
        file.by_ref().take(16).read_to_end(&mut header)?;
        // Its process was killed between creating it and giving it a size.
        if header.is_empty() {
            return Ok(Self::default());
        }
        if header.len() < 16 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let word = |at: usize| {
            u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
        };
        if ![0, MAGIC].contains(&word(0)) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        // Or before the header was written: no probe marks anything earlier.
        if [0, 4, 8, 12].into_iter().any(|at| word(at) == 0) {
            return Ok(Self::default());
        }
        let (slots, block, span) = (word(4) as usize, u64::from(word(8)), u64::from(word(12)));
        let place = |test: u64| test / block * span + 64 + test % block * slots as u64;
        let mut process = Self::default();
        process
            .tests
            .push((String::new(), None, marked(&file, place(0), slots)?));
        // A name that is cut short is one its process did not write.
        let names = fs::read(hits.with_extension("names")).unwrap_or_default();
        for line in String::from_utf8_lossy(&names).lines() {
            let Some((kind, rest)) = line.split_at_checked(1) else {
                continue;
            };
            let Some((number, rest)) = rest.split_once('\t') else {
                continue;
            };
            let number = number.parse::<usize>().unwrap_or_default();
            if kind == "S" {
                let probes = marked(&file, place(number as u64), slots)?;
                process.tests.push((rest.to_owned(), None, probes));
            } else if let Some((how, seconds)) = rest.split_once('\t')
                && let Some(test) = process.tests.get_mut(number)
            {
                let status = match how {
                    "p" => "passed",
                    "s" => "skipped",
                    _ => "failed",
                };
                let seconds = seconds.parse::<f64>().unwrap_or_default();
                test.1 = Some((status, (seconds * 1000.0).ceil() as u64));
            }
        }
        Ok(process)
    }
}

/// What Swift Testing wrote of its tests.
#[derive(Default)]
struct Events {
    places: BTreeMap<String, String>,
    tags: BTreeMap<String, Vec<String>>,
    started: BTreeMap<String, f64>,
    failed: BTreeSet<String>,
    ended: Vec<(String, &'static str, Option<u64>)>,
}

impl Events {
    fn read(bytes: &[u8]) -> Self {
        let mut events = Self::default();
        for line in bytes.split(|byte| *byte == b'\n') {
            // A line that is cut short is one its process did not finish.
            if let Ok(record) = serde_json::from_slice::<Value>(line) {
                events.take(&record);
            }
        }
        events
    }

    fn take(&mut self, record: &Value) {
        let payload = &record["payload"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        if record["kind"] == "test" {
            if payload["kind"] == "function" {
                let id = text(&payload["id"]);
                let place = &payload["sourceLocation"];
                let file = place["filePath"].as_str().or(place["_filePath"].as_str());
                self.places
                    .insert(id.clone(), file.unwrap_or_default().to_owned());
                let tags = payload["tags"].as_array().or(payload["_tags"].as_array());
                let tags = tags.into_iter().flatten().filter_map(Value::as_str);
                let tags = tags.map(|tag| legible(tag.trim_start_matches('.')));
                self.tags.insert(id, tags.collect());
            }
            return;
        }
        let id = text(&payload["testID"]);
        let now = payload["instant"]["absolute"].as_f64().unwrap_or_default();
        match payload["kind"].as_str().unwrap_or_default() {
            "testStarted" => {
                self.started.insert(id, now);
            }
            "issueRecorded" => {
                let issue = &payload["issue"];
                let warns = issue["severity"].as_str().or(issue["_severity"].as_str());
                if issue["isKnown"] != true && warns != Some("warning") {
                    self.failed.insert(id);
                }
            }
            "testSkipped" => self.ended.push((id, "skipped", None)),
            "testEnded" => {
                let status = match self.failed.contains(&id) {
                    true => "failed",
                    false => "passed",
                };
                let started = self.started.get(&id);
                let took = started.map(|start| ((now - start) * 1000.0).ceil() as u64);
                self.ended.push((id, status, took));
            }
            _ => {}
        }
    }
}

/// Reads what the tests of `packages` left, each in its own directory with the
/// number of its first probe.
pub(crate) fn read_swift_evidence(
    copy: &Path,
    packages: &[(PathBuf, Package)],
    bases: &[usize],
) -> Result<Recorded, String> {
    let mut recorded = Recorded::default();
    for (kept, base) in packages.iter().zip(bases) {
        let directory = crate::swift_build::evidence_in(&kept.0);
        let unreadable = |error| format!("{}: {error}", directory.display());
        // fault-site: swift-evidence.read-dir
        let mut paths = fs::read_dir(&directory)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.path()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(unreadable)?;
        paths.sort();
        let ending = |end: &str| {
            let paths = paths
                .iter()
                .filter(|path| path.extension() == Some(end.as_ref()));
            paths.cloned().collect::<Vec<_>>()
        };
        let hits = ending("hits");
        let processes = crate::threads::parallel_map_up_to(&hits, 8, |path| Process::read(path));
        for process in processes {
            let mut tests = process.map_err(unreadable)?.tests.into_iter();
            // What ran outside is the first, and named after no test.
            let outside = tests.next().into_iter().flat_map(|(_, _, probes)| probes);
            recorded.outside.extend(outside.map(|probe| base + probe));
            for (told, end, probes) in tests {
                let probes = probes.into_iter().map(|probe| base + probe);
                let (name, runner) = named(&told);
                let test = recorded.test(&name, runner);
                test.probes.extend(probes);
                test.place = place_in(&told);
                if let Some((status, milliseconds)) = end {
                    // How it ended last is how it ended.
                    test.status = status;
                    *test.milliseconds.get_or_insert_default() += milliseconds;
                }
            }
        }
        #[cfg(target_os = "macos")]
        crate::xcode_results::add(&mut recorded, &kept.1, &ending("results"))?;
        for path in ending("events").iter().chain(&ending("elsewhere")) {
            let mut bytes = fs::read(path).unwrap_or_default();
            if path.extension() == Some("elsewhere".as_ref()) {
                bytes = fs::read(&*String::from_utf8_lossy(&bytes)).unwrap_or_default();
            }
            let events = Events::read(&bytes);
            for (id, file) in &events.places {
                let test = recorded.test(without_place(id), SWIFT_TESTING);
                let file = Path::new(file).strip_prefix(copy).ok();
                test.file = file.map(|file| file.to_string_lossy().into_owned());
                test.tags.clone_from(&events.tags[id]);
            }
            for (id, status, took) in events.ended {
                // A suite ends too.
                if events.places.contains_key(&id) {
                    let test = recorded.test(without_place(&id), SWIFT_TESTING);
                    test.status = status;
                    if let Some(took) = took {
                        *test.milliseconds.get_or_insert_default() += took;
                    }
                }
            }
        }
    }
    Ok(recorded)
}

/// What a run recorded, and what its report calls each test.
pub(crate) struct SwiftRecorded {
    pub(crate) evidence: OwnedEvidence,
    pub(crate) outcomes: Vec<OwnedTestOutcome>,
}

/// Says what kind each test is of: the one a tag names, or else its
/// directory's name.
pub(crate) fn name_kinds(results: &mut [RawTestResult]) {
    for result in results {
        let tags = &result.provenance.tags;
        let kind = crate::test_kind::with_tags(result.test_file.as_deref(), tags);
        result.provenance.kind = kind.into();
    }
}

impl Recorded {
    /// Puts together what the processes left: `exit_code` is how the command
    /// that started them ended.
    pub(crate) fn assemble(self, measured: &Measured, exit_code: i32) -> SwiftRecorded {
        let proves = |probes: &BTreeSet<usize>| {
            let probes = probes
                .iter()
                .filter_map(|probe| measured.proves.get(*probe));
            probes
                .flatten()
                .map(|number| (*number, 1))
                .collect::<crate::owned_evidence::Probes>()
        };
        let runner = self
            .tests
            .values()
            .next()
            .map_or(XCTEST, |test| test.runner);
        let nothing = self.tests.is_empty();
        let mut evidence = OwnedEvidence {
            widths: measured.widths.clone(),
            ..OwnedEvidence::default()
        };
        let mut outcomes = Vec::new();
        for (name, test) in self.tests {
            let file = || {
                measured
                    .file_of(&test.class, &test.method)
                    .map(str::to_owned)
            };
            outcomes.push(OwnedTestOutcome {
                name: name.clone(),
                package: test.package.clone(),
                file: test.file.or_else(file),
                status: test.status.to_owned(),
                runner: test.runner.to_owned(),
                attributed: true,
                setup: false,
            });
            evidence.tests.push(OwnedTestEvidence {
                probes: proves(&test.probes),
                name,
                package: test.package,
                status: test.status.to_owned(),
                duration_ms: test.milliseconds,
                runner: test.runner.to_owned(),
                tags: test.tags,
                unattributed: false,
                vectors: Vec::new(),
            });
        }
        let outside = proves(&self.outside);
        if !outside.is_empty() {
            // Where no test was told of, all of the run is here, and what ran
            // in a run that failed is no evidence that anything works.
            let status = if exit_code != 0 && nothing {
                "failed"
            } else {
                "passed"
            };
            outcomes.push(OwnedTestOutcome {
                name: OUTSIDE.into(),
                package: ".".into(),
                file: None,
                status: status.into(),
                runner: runner.into(),
                attributed: true,
                setup: true,
            });
            evidence.tests.push(OwnedTestEvidence {
                name: OUTSIDE.into(),
                package: ".".into(),
                status: status.into(),
                runner: runner.into(),
                probes: outside,
                ..OwnedTestEvidence::default()
            });
        }
        read_ends(&mut evidence, &measured.probes);
        SwiftRecorded { evidence, outcomes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_is_named_as_a_filter_knows_it() {
        for (told, name) in [
            (
                "t:Shop.Suite/adds()/A.swift:1:2",
                ("Shop.Suite/adds()", SWIFT_TESTING),
            ),
            ("t:Shop.`a / b`()", ("Shop.`a / b`()", SWIFT_TESTING)),
            ("t:Shop.one()", ("Shop.one()", SWIFT_TESTING)),
            (
                "x:Shop.Tests|-[Shop.Tests testOne]",
                ("Shop.Tests/testOne", XCTEST),
            ),
            ("x:Shop.Tests|Tests.testOne", ("Shop.Tests/testOne", XCTEST)),
        ] {
            let (read, runner) = named(told);
            assert_eq!((read.as_str(), runner), name, "{told}");
        }
    }

    #[test]
    fn a_name_has_no_line_breaks_in_a_report() {
        let mut recorded = Recorded::default();
        let test = recorded.test("Shop.Suite/`a\nb`()", SWIFT_TESTING);
        assert_eq!(
            (
                test.package.as_str(),
                test.class.as_str(),
                test.method.as_str()
            ),
            ("Shop", "Suite", "`a b`()")
        );
        let test = recorded.test("alone", XCTEST);
        assert_eq!(
            (
                test.package.as_str(),
                test.class.as_str(),
                test.method.as_str()
            ),
            ("alone", "", "alone")
        );
    }

    /// Each version of Swift Testing's events is read, and what one that was
    /// killed left of a line is not.
    #[test]
    fn events_say_how_tests_ended() {
        let test = |id: &str, more: Value| {
            let mut payload = serde_json::json!({"kind": "function", "id": id});
            payload
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            serde_json::json!({"kind": "test", "payload": payload})
        };
        let event = |kind: &str, id: &str, at: f64, issue: Value| {
            serde_json::json!({"kind": "event", "payload": {
                "kind": kind, "testID": id, "instant": {"absolute": at}, "issue": issue,
            }})
        };
        let none = Value::Null;
        let records = [
            test(
                "a",
                serde_json::json!({"sourceLocation": {"_filePath": "/A.swift"}, "_tags": [".slow"]}),
            ),
            test(
                "b",
                serde_json::json!({"sourceLocation": {"filePath": "/B.swift"}, "tags": ["e2e"]}),
            ),
            serde_json::json!({"kind": "test", "payload": {"kind": "suite", "id": "s"}}),
            event("runStarted", "", 0.0, none.clone()),
            event("testStarted", "a", 1.0, none.clone()),
            event(
                "issueRecorded",
                "a",
                1.1,
                serde_json::json!({"isKnown": true}),
            ),
            event(
                "issueRecorded",
                "a",
                1.1,
                serde_json::json!({"severity": "warning"}),
            ),
            event(
                "issueRecorded",
                "a",
                1.1,
                serde_json::json!({"_severity": "warning"}),
            ),
            event("testEnded", "a", 1.5, none.clone()),
            event(
                "issueRecorded",
                "b",
                1.1,
                serde_json::json!({"severity": "error"}),
            ),
            event("testEnded", "b", 2.0, none.clone()),
            event("testSkipped", "c", 2.0, none),
        ];
        let lines = records.map(|record| format!("{record}\n")).concat();
        let events = Events::read(format!("{lines}{{\"kind\": \"ev").as_bytes());
        assert_eq!(events.places["a"], "/A.swift");
        assert_eq!(events.places["b"], "/B.swift");
        assert_eq!(
            (&events.tags["a"][..], &events.tags["b"][..]),
            (&["slow".to_owned()][..], &["e2e".to_owned()][..])
        );
        assert_eq!(
            events.ended,
            [
                ("a".to_owned(), "passed", Some(500)),
                ("b".to_owned(), "failed", None),
                ("c".to_owned(), "skipped", None),
            ]
        );
    }

    /// What a process wrote of its tests is read as far as it goes.
    #[test]
    fn a_process_that_was_killed_leaves_what_it_wrote() {
        let place =
            std::env::temp_dir().join(format!("supercov-swift-process-{}", std::process::id()));
        std::fs::create_dir_all(&place).unwrap();
        let (slots, block, span) = (4_u32, 8_u32, 96_u32);
        let mut bytes = vec![0_u8; 64 + 4 * 4];
        for (at, number) in [(0, MAGIC), (4, slots), (8, block), (12, span)] {
            bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
        }
        // The third probe outside, and the first of the test numbered 1.
        bytes[64 + 2] = 1;
        bytes[64 + 4] = 1;
        let hits = place.join("1.hits");
        std::fs::write(&hits, &bytes).unwrap();
        std::fs::write(
            hits.with_extension("names"),
            "S1\tx:A.B|B.testC\nE1\ts\t0.5\nE1\tf\tsoon\nE9\tp\t1\nE1\tcut\n\nS\n\u{e9}1\t2\nS2\tx:A.B|B.testD\nE2\tp\t0.25\n",
        )
        .unwrap();
        let process = Process::read(&hits).unwrap();
        assert_eq!(
            process.tests,
            [
                (String::new(), None, vec![2]),
                ("x:A.B|B.testC".to_owned(), Some(("failed", 0)), vec![0]),
                ("x:A.B|B.testD".to_owned(), Some(("passed", 250)), vec![]),
            ]
        );
        // The second test's marks are not in the file.
        std::fs::write(&hits, &bytes[..72]).unwrap();
        assert!(Process::read(&hits).is_err());
        let evidence = crate::swift_build::evidence_in(&place);
        std::fs::create_dir_all(&evidence).unwrap();
        std::fs::write(evidence.join("1.hits"), &bytes[..10]).unwrap();
        let packages = [(place.clone(), Package::default())];
        assert!(read_swift_evidence(&place, &packages, &[0]).is_err());
        std::fs::write(&hits, &bytes[..10]).unwrap();
        assert!(Process::read(&hits).is_err());
        std::fs::write(&hits, &bytes[..66]).unwrap();
        assert!(Process::read(&hits).is_err());
        assert!(Process::read(&place.join("none")).is_err());
        assert!(Process::read(&place).is_err(), "a directory");
        // What is no such file is refused.
        bytes[0] ^= 1;
        std::fs::write(&hits, &bytes).unwrap();
        assert!(Process::read(&hits).is_err());
        // A process killed before it wrote the header recorded nothing.
        for left in [Vec::new(), vec![0; bytes.len()]] {
            std::fs::write(&hits, &left).unwrap();
            assert_eq!(Process::read(&hits).unwrap().tests, []);
            std::fs::write(evidence.join("1.hits"), &left).unwrap();
            let recorded = read_swift_evidence(&place, &packages, &[0]).unwrap();
            assert!(recorded.tests.is_empty() && recorded.outside.is_empty());
        }
        std::fs::remove_dir_all(&place).unwrap();
    }

    /// What ran outside of tests in a run that failed proves nothing only
    /// where no test was told of.
    #[test]
    fn what_ran_outside_failed_with_a_run_that_has_no_tests() {
        name_kinds(&mut []);
        let mut measured = crate::swift_map::measured(&[], Default::default(), None).unwrap();
        measured.proves.push(vec![0]);
        for (exit_code, has_test, status) in [
            (0, false, "passed"),
            (1, false, "failed"),
            (1, true, "passed"),
            (0, true, "passed"),
        ] {
            let mut recorded = Recorded::default();
            recorded.outside.insert(0);
            if has_test {
                recorded.test("A.B/c", XCTEST).status = "failed";
            }
            let told = recorded.assemble(&measured, exit_code);
            let outside = told
                .evidence
                .tests
                .iter()
                .filter(|test| test.name == OUTSIDE);
            let outside = outside.map(|test| test.status.as_str()).collect::<Vec<_>>();
            assert_eq!(outside, [status], "exit {exit_code}, {has_test}");
        }
    }
}
