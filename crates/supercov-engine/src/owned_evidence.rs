//! Turning what a Supercov-owned runtime wrote into the model the report reads.
//!
//! Go, Java and Kotlin share a reader. A JVM already holds a test's pairs
//! in a compact form to keep its heap small. The header `SCVJVP01` means it
//! wrote those bytes directly. Without it, including in older JVM files,
//! each number in a pair occupies eight bytes.
//!
//! The transport itself is deliberately dumb — sparse pairs of probe ids and packed
//! vector words — because everything it could have computed instead is cheaper
//! to compute here, once, than in a process that is trying to run tests. The
//! mapping from probe id back to obligation lives in the manifest this module
//! is handed, so the runtime never carries a string.

use std::collections::{BTreeMap, BTreeSet};

use supercov_contracts::{
    AttributionPrecision, ExecutionModel, FrontendAttribution, FrontendLimitation,
    FrontendLimitationScope, FrontendRunDeclaration, FrontendRunnerDeclaration,
    LANGUAGE_FRONTEND_PROTOCOL_VERSION,
};

use crate::coverage_analysis::McdcVector;
use crate::coverage_report::{
    CoverageManifest, CoverageModelDeclaration, CoveragePhase, CoverageReportRequest,
    DecisionSnapshot, ExecutionScope, ExitCodeInput, PersistedCoverageModel, RawTestResult,
    RuntimeSnapshot, TestProvenance,
};
use crate::hits::{Hits, Marks};
use std::sync::Arc;

/// The one phase an owned frontend can speak for is the test body itself, but
/// a phase identifies itself across the whole run: two tests naming their
/// bodies the same thing would be one phase claimed twice.
fn test_phase(test_id: &str) -> String {
    format!("{test_id}#call")
}
use crate::evidence_archive::EvidenceArchiveEntry;
use crate::go_instrumenter::{GoProbe, GoProbeTarget};
use crate::interned::{FastMap, FastSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedEvidenceError {
    Truncated(&'static str),
}

impl std::fmt::Display for OwnedEvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OwnedEvidenceError::Truncated(part) => {
                write!(f, "Coverage evidence ended in the middle of its {part}")
            }
        }
    }
}

/// One evaluation of a decision, as the runtime packed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackedVector {
    pub decision: u32,
    pub key: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnedTestEvidence {
    pub name: String,
    /// The package whose binary recorded it, where a run merges several
    /// (Go): two packages may each have a `TestLRU`, and each is its own
    /// test. Empty where the evidence is one process's.
    pub package: String,
    /// How the test ended, as the framework saw it: `passed`, `failed` or
    /// `skipped`.
    pub status: String,
    /// How long it took, where its runtime timed it: the status is then
    /// written `<status>@<milliseconds>`.
    pub duration_ms: Option<u64>,
    /// Which runner announced it. Empty where the frontend has only one, in
    /// which case that one is the answer.
    pub runner: String,
    /// The tags the framework gave the test: a JUnit `@Tag`, a TestNG group.
    pub tags: Vec<String>,
    /// Whether what this test reached could be credited to it. False for a Go
    /// test that called `t.Parallel()`, an Example or a Fuzz target: the test
    /// ran and its coverage is in the run-wide totals, and nothing can say
    /// which of those totals were its.
    pub unattributed: bool,
    /// Probe id to the bitmask it was observed with.
    pub probes: Probes,
    pub vectors: Vec<PackedVector>,
}

/// The probes a test reached, by id, each with its bits. A list and not a
/// map: a run holds one for each test, and only ever reads it through.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Probes(Vec<(u32, u32)>);

impl Probes {
    pub fn keys(&self) -> impl Iterator<Item = &u32> {
        self.0.iter().map(|(probe, _)| probe)
    }

    /// Adds what `others` have: the bits of a probe that is in both are both's.
    pub fn merge(&mut self, others: impl IntoIterator<Item = (u32, u32)>) {
        self.0.extend(others);
        self.order(|kept, next| kept | next);
    }

    /// Rebuild from two ordered lists of distinct ids. A taken arm
    /// replaces the bits of a probe with the same id.
    fn replace_with_arms(&mut self, mut rest: &[(u32, u32)], taken: &[u32]) {
        let both = &mut self.0;
        both.clear();
        both.reserve(rest.len() + taken.len());
        for &arm in taken {
            let below = rest
                .iter()
                .position(|(probe, _)| *probe >= arm)
                .unwrap_or(rest.len());
            both.extend_from_slice(&rest[..below]);
            rest = &rest[below..];
            if rest.first().is_some_and(|(probe, _)| *probe == arm) {
                rest = &rest[1..];
            }
            both.push((arm, ARM_TAKEN));
        }
        both.extend_from_slice(rest);
    }

    fn order(&mut self, both: impl Fn(u32, u32) -> u32) {
        if self
            .0
            .is_sorted_by(|(before, _), (after, _)| before < after)
        {
            return;
        }
        self.0.sort_by_key(|(probe, _)| *probe);
        self.0.dedup_by(|(next, bits), (probe, kept)| {
            let same = next == probe;
            if same {
                *kept = both(*kept, *bits);
            }
            same
        });
    }
}

impl std::ops::Deref for Probes {
    type Target = [(u32, u32)];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl IntoIterator for Probes {
    type Item = (u32, u32);
    type IntoIter = std::vec::IntoIter<(u32, u32)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// Of a probe that comes twice the last holds, as in a map.
impl FromIterator<(u32, u32)> for Probes {
    fn from_iter<T: IntoIterator<Item = (u32, u32)>>(probes: T) -> Self {
        let mut probes = Self(probes.into_iter().collect());
        probes.order(|_, last| last);
        probes
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnedEvidence {
    /// Run-wide probe totals, the union of every test's.
    pub global: Vec<u32>,
    pub tests: Vec<OwnedTestEvidence>,
    /// Conditions per decision, as the manifest ordered them.
    pub widths: Vec<u8>,
    /// Every distinct vector each decision produced, run-wide.
    pub decision_vectors: Vec<Vec<u64>>,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Cursor<'_> {
    /// A capacity for `count` items, none of which is smaller than a byte:
    /// never more than the bytes left, whatever a damaged count says.
    fn capacity(&self, count: usize) -> usize {
        count.min(self.bytes.len().saturating_sub(self.offset))
    }

    fn u64(&mut self, part: &'static str) -> Result<u64, OwnedEvidenceError> {
        // The offset never passes the end of the bytes, so eight more is a
        // position: only a length read from the file can overflow.
        let end = self.offset + 8;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(OwnedEvidenceError::Truncated(part))?;
        self.offset = end;
        Ok(u64::from_le_bytes(slice.try_into().expect("eight bytes")))
    }

    fn take(&mut self, length: usize, part: &'static str) -> Result<&[u8], OwnedEvidenceError> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or(OwnedEvidenceError::Truncated(part))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(OwnedEvidenceError::Truncated(part))?;
        self.offset = end;
        Ok(slice)
    }

    fn text(&mut self, length: usize, part: &'static str) -> Result<String, OwnedEvidenceError> {
        let slice = self.take(length, part)?;
        // A test's name can hold bytes that are no text: PHP's strings are bytes.
        Ok(String::from_utf8_lossy(slice).into_owned())
    }

    /// The length bounds both the allocation and the numbers we can read.
    /// A partial pair cannot borrow bytes from the next part of the file.
    fn packed<T>(
        &mut self,
        part: &'static str,
        mut pair: impl FnMut(u32, u64) -> Option<T>,
    ) -> Result<Vec<T>, OwnedEvidenceError> {
        let missing = || OwnedEvidenceError::Truncated(part);
        // A length too large for this platform cannot fit in the
        // remaining slice. Let take reject it without wrapping.
        let length = usize::try_from(self.u64(part)?).unwrap_or(usize::MAX);
        let mut rest = self.take(length, part)?;
        let mut pairs = Vec::with_capacity(length / 2);
        let mut id = 0_u32;
        while !rest.is_empty() {
            let delta = unsigned(&mut rest).and_then(|n| u32::try_from(n).ok());
            id = delta.and_then(|n| id.checked_add(n)).ok_or_else(missing)?;
            let next = unsigned(&mut rest).and_then(|value| pair(id, value));
            pairs.push(next.ok_or_else(missing)?);
        }
        Ok(pairs)
    }
}

/// One unsigned variable-length integer as `Supercov.packed` writes it.
/// The last byte must end the number and fit in the remaining bits.
fn unsigned(bytes: &mut &[u8]) -> Option<u64> {
    let (&first, rest) = bytes.split_first()?;
    *bytes = rest;
    if first < 128 {
        return Some(u64::from(first));
    }
    let mut value = u64::from(first & 127);
    let mut shift = 7;
    loop {
        let (&next, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 63 && next > 1 {
            return None;
        }
        value |= u64::from(next & 127) << shift;
        if next < 128 {
            return (next != 0).then_some(value);
        }
        shift += 7;
    }
}

/// Read the transport. A truncated file is an error rather than a short read:
/// a run that was killed half way through has partial evidence, and reporting
/// it as though it were complete would understate coverage as a fact.
pub fn read_evidence(bytes: &[u8]) -> Result<OwnedEvidence, OwnedEvidenceError> {
    let compact = bytes.strip_prefix(b"SCVJVP01");
    let mut cursor = Cursor {
        bytes: compact.unwrap_or(bytes),
        offset: 0,
    };
    let probe_count = cursor.u64("probe totals")? as usize;
    let mut global = Vec::with_capacity(cursor.capacity(probe_count));
    for _ in 0..probe_count {
        global.push(cursor.u64("probe totals")? as u32);
    }
    let test_count = cursor.u64("test count")? as usize;
    let mut tests = Vec::with_capacity(cursor.capacity(test_count));
    for _ in 0..test_count {
        let length = cursor.u64("test name")? as usize;
        let name = cursor.text(length, "test name")?;
        let status_length = cursor.u64("test status")? as usize;
        let status = cursor.text(status_length, "test status")?;
        let (status, duration_ms) = match status.split_once('@') {
            Some((status, millis)) => (status.to_owned(), millis.parse().ok()),
            None => (status, None),
        };
        // Whether the probes below are this test's own. An empty probe list
        // means "reached nothing" when they are and "nothing can say what it
        // reached" when they are not, and the two must never be conflated.
        let unattributed = cursor.u64("test attribution")? != 0;
        let runner_length = cursor.u64("test runner")? as usize;
        let runner = cursor.text(runner_length, "test runner")?;
        let tag_count = cursor.u64("test tags")? as usize;
        let mut tags = Vec::with_capacity(tag_count.min(64));
        for _ in 0..tag_count {
            let tag_length = cursor.u64("test tags")? as usize;
            let tag = cursor.text(tag_length, "test tags")?;
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let (probes, vectors) = if compact.is_some() {
            // The sweep emits one entry per slot. Only a decision may
            // have several different vectors at the same id.
            let mut last = None;
            let probes = cursor.packed("test probes", |id, bits| {
                if id as usize >= probe_count || last == Some(id) {
                    return None;
                }
                last = Some(id);
                Some((id, u32::try_from(bits).ok()?))
            })?;
            let vectors = cursor.packed("test vectors", |decision, key| {
                Some(PackedVector { decision, key })
            })?;
            (Probes(probes), vectors)
        } else {
            let hits = cursor.u64("test probes")? as usize;
            let probes = (0..hits)
                .map(|_| {
                    let index = cursor.u64("test probes")? as u32;
                    Ok((index, cursor.u64("test probes")? as u32))
                })
                .collect::<Result<Probes, OwnedEvidenceError>>()?;
            let vector_count = cursor.u64("test vectors")? as usize;
            let mut vectors = Vec::with_capacity(cursor.capacity(vector_count));
            for _ in 0..vector_count {
                let decision = cursor.u64("test vectors")? as u32;
                vectors.push(PackedVector {
                    decision,
                    key: cursor.u64("test vectors")?,
                });
            }
            (probes, vectors)
        };
        tests.push(OwnedTestEvidence {
            package: String::new(),
            name,
            status,
            duration_ms,
            runner,
            tags,
            unattributed,
            probes,
            vectors,
        });
    }
    let decision_count = cursor.u64("decision table")? as usize;
    let mut widths = Vec::with_capacity(cursor.capacity(decision_count));
    let mut decision_vectors = Vec::with_capacity(cursor.capacity(decision_count));
    for _ in 0..decision_count {
        widths.push(cursor.u64("decision table")? as u8);
        let keys = cursor.u64("decision table")? as usize;
        let mut seen = Vec::with_capacity(cursor.capacity(keys));
        for _ in 0..keys {
            seen.push(cursor.u64("decision table")?);
        }
        decision_vectors.push(seen);
    }
    Ok(OwnedEvidence {
        global,
        tests,
        widths,
        decision_vectors,
    })
}

const PACKED_VALUE_SHIFT: u32 = 24;
const PACKED_OUTCOME_SHIFT: u32 = 48;

/// Unpack one evaluation into the vector MC/DC is judged from.
///
/// A condition the run never evaluated is `None`, not `false`. That is the
/// distinction the whole measurement rests on: `a && b` with `a` false says
/// nothing about `b`, and recording it as `false` would claim it had been
/// tested.
pub fn unpack_vector(key: u64, width: u8) -> McdcVector {
    let evaluated = key & ((1 << PACKED_VALUE_SHIFT) - 1);
    let values = (key >> PACKED_VALUE_SHIFT) & ((1 << PACKED_VALUE_SHIFT) - 1);
    McdcVector {
        values: (0..width)
            .map(|index| {
                let bit = 1_u64 << index;
                (evaluated & bit != 0).then_some(values & bit != 0)
            })
            .collect(),
        outcome: (key >> PACKED_OUTCOME_SHIFT) & 1 == 1,
    }
}

/// Gives each decision end reached (`GoProbeTarget::End`) as what it says: the
/// decision's vector, and the branch arm it took; and each probe that has no
/// store of its own (`GoProbe::by`) wherever one that says it was reached.
pub fn read_ends(evidence: &mut OwnedEvidence, probes: &BTreeMap<u64, GoProbe>) {
    let ends = probes
        .iter()
        .filter_map(|(id, probe)| match probe.target {
            GoProbeTarget::End {
                decision,
                vector,
                alternative,
            } => Some((
                *id as u32,
                (
                    PackedVector {
                        decision,
                        key: vector,
                    },
                    alternative,
                ),
            )),
            _ => None,
        })
        .collect::<FastMap<_, _>>();
    let mut said = FastMap::<u32, Vec<u32>>::default();
    for (id, probe) in probes {
        for by in &probe.by {
            said.entry(*by as u32).or_default().push(*id as u32);
        }
    }
    if ends.is_empty() && said.is_empty() {
        return;
    }
    // Both by the probe's own number: every test asks for each it reached.
    enum Says<'a> {
        Nothing,
        End(PackedVector, u32),
        Also(&'a [u32]),
    }
    let last = ends.keys().chain(said.keys()).max();
    let mut says = Vec::new();
    says.resize_with(last.map_or(0, |last| *last as usize + 1), || Says::Nothing);
    for (by, also) in &said {
        says[*by as usize] = Says::Also(also);
    }
    for (probe, (vector, alternative)) in &ends {
        says[*probe as usize] = Says::End(*vector, *alternative);
    }
    // Tests already hold their probes in order. Only the probes implied
    // by a hit need sorting. Reuse the two scratch lists between tests.
    let mut taken = Vec::<u32>::new();
    let mut kept = Vec::new();
    evidence.tests.iter_mut().for_each(|test| {
        taken.clear();
        kept.clear();
        for &(probe, bits) in test.probes.iter() {
            match says.get(probe as usize).unwrap_or(&Says::Nothing) {
                Says::End(vector, alternative) => {
                    taken.push(*alternative);
                    test.vectors.push(*vector);
                    continue;
                }
                Says::Also(also) => taken.extend_from_slice(also),
                Says::Nothing => {}
            }
            kept.push((probe, bits));
        }
        if taken.is_empty() {
            return;
        }
        taken.sort_unstable();
        taken.dedup();
        test.probes.replace_with_arms(&kept, &taken);
    });
    for (by, also) in said {
        if evidence
            .global
            .get(by as usize)
            .is_some_and(|hit| *hit != 0)
        {
            also.iter()
                .for_each(|probe| evidence.global[*probe as usize] = ARM_TAKEN);
        }
    }
    for probe in 0..evidence.global.len() {
        if evidence.global[probe] != 0
            && let Some((_, alternative)) = ends.get(&(probe as u32))
        {
            evidence.global[probe] = 0;
            // The arm's probe was numbered before its decision's ends.
            evidence.global[*alternative as usize] = ARM_TAKEN;
        }
    }
}

/// Gives each vector its decision's place in the manifest, for a runtime that
/// indexes decisions by slot: `slots` holds the slot of each, in the
/// manifest's order.
pub fn order_decisions(evidence: &mut OwnedEvidence, slots: &[u32]) {
    let places = slots
        .iter()
        .zip(0_u32..)
        .map(|(slot, place)| (*slot, place))
        .collect::<BTreeMap<_, _>>();
    for test in &mut evidence.tests {
        test.vectors.retain_mut(|vector| {
            let place = places.get(&vector.decision);
            place.is_some_and(|place| {
                vector.decision = *place;
                true
            })
        });
    }
}

/// What a branch arm's probe holds once it ran.
pub(crate) const ARM_TAKEN: u32 = 2;

/// How a test's name and package became the identity the report uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedTestOutcome {
    pub name: String,
    pub package: String,
    pub file: Option<String>,
    /// `passed`, `failed` or `skipped`, as the runner reported it.
    pub status: String,
    /// Which runner announced it, as the frontend declares that runner. Empty
    /// where the frontend has only one.
    pub runner: String,
    /// Whether what this test reached could be credited to it. False for a Go
    /// test that called `t.Parallel()`, an Example or a Fuzz target: it ran,
    /// and its coverage is in the run-wide record rather than in its own.
    pub attributed: bool,
    /// Whether this is a test class's own work rather than a test: what ran
    /// outside every test of the class (its `@BeforeAll`, its parameter
    /// sources), which each of its tests runs after.
    pub setup: bool,
}

/// How a language's runner attributes what it records.
///
/// Declared rather than assumed. A frontend that overstates its precision is
/// worse than one that admits a gap, because the report would then present a
/// guess as a measurement.
pub fn go_declaration() -> FrontendRunDeclaration {
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-go".into(),
        frontend_version: "go-owned-v1".into(),
        language: "go".into(),
        // Supercov owns the probes: `go test -cover` is a development oracle
        // here, not a product input.
        structural_source: supercov_contracts::StructuralSource::OwnedProbes,
        runners: vec![FrontendRunnerDeclaration {
            runner: "go-test".into(),
            // Go runs a package's tests one after another unless a test opts
            // into parallelism, and Supercov runs one package at a time.
            execution_model: ExecutionModel::SerialInProcess,
            attribution: exact_per_test(),
            limitations: {
                let mut limitations = owned_attribution_limitations("go");
                limitations.push(FrontendLimitation {
                    id: "go-parallel-tests".into(),
                    scopes: vec![FrontendLimitationScope::Test],
                    reason:
                        "a test that calls t.Parallel() runs alongside others, so work it does after that call is recorded run-wide rather than against that test"
                            .into(),
                });
                limitations
            },
        }],
        structural_limitations: Vec::new(),
    }
}

/// What a Go run's numbers mean, so a reader is never left to infer it.
pub fn go_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "go".into(),
        variant: "go-owned-probes-v1".into(),
        name: "supercov-go-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the module's own Go sources was observed; explicit manifest limitations identify unmeasured Go surfaces.".into(),
        measured: vec![
            "owned Go statements and function entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution for tests that do not call t.Parallel()".into(),
        ],
        not_measured: vec![
            "generated code, vendored packages and testdata".into(),
            "work a test does after calling t.Parallel(), which counts run-wide".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// The JVM's, where each framework reports a test's start and finish and
/// attribution follows the lifecycle the framework itself defines.
///
/// Three runners, because there are three lifecycles. The JUnit Platform
/// covers every engine built on it — Jupiter, Vintage, Kotest, Spock — and
/// TestNG, which is not one, reports through its own listener interface. Ant's
/// `<junit>` task runs JUnit 4 itself, off the platform, and reports through
/// its result formatters. They measure the same way and say so with the same
/// precision; what differs is who does the announcing.
pub fn jvm_declaration() -> FrontendRunDeclaration {
    let runner = |name: &str, concurrency: &str| FrontendRunnerDeclaration {
        runner: name.into(),
        execution_model: ExecutionModel::SerialInProcess,
        attribution: exact_per_test(),
        limitations: {
            let mut limitations = owned_attribution_limitations(name);
            limitations.push(FrontendLimitation {
                id: format!("{name}-parallel-execution"),
                scopes: vec![FrontendLimitationScope::Test],
                reason: format!(
                    "with {concurrency}, tests overlap in one process; work they do concurrently is recorded run-wide rather than against a single test, and condition coverage is dropped because concurrent evaluations corrupt it"
                ),
            });
            limitations
        },
    };
    FrontendRunDeclaration {
        protocol_version: LANGUAGE_FRONTEND_PROTOCOL_VERSION,
        frontend_id: "supercov-jvm".into(),
        frontend_version: "jvm-owned-v1".into(),
        language: "jvm".into(),
        structural_source: supercov_contracts::StructuralSource::OwnedProbes,
        runners: vec![
            runner("junit-platform", "JUnit parallel execution enabled"),
            runner("ant-junit", "Ant's <junit> running test classes in threads"),
            runner("testng", "TestNG's parallel suites or methods"),
        ],
        structural_limitations: Vec::new(),
    }
}

/// What a JVM run's numbers mean.
pub fn jvm_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "jvm".into(),
        variant: "jvm-owned-probes-v1".into(),
        name: "supercov-jvm-owned-v1".into(),
        completeness_meaning: "Every obligation Supercov derived from the project's own Java and Kotlin sources was observed; explicit manifest limitations identify unmeasured JVM surfaces.".into(),
        measured: vec![
            "owned Java and Kotlin statements and method entries".into(),
            "owned atomic condition vectors and decision outcomes".into(),
            "exact per-test attribution through the JUnit Platform's own lifecycle".into(),
        ],
        not_measured: vec![
            "generated sources, and bytecode with no source in the project".into(),
            "tests run concurrently, which count run-wide and drop condition coverage".into(),
            "causal linkage to individual actions".into(),
            "all input values, semantic partitions, paths, or concurrency interleavings".into(),
            "mutation score or assertion fault-detection strength".into(),
        ],
    }
}

/// What the owned frontends cannot attribute, and why.
///
/// The contract will not accept a precision below `Exact` without a limitation
/// naming that scope, which is the right rule: a number that quietly means
/// less than it appears to is worse than one that says so. Supercov measures
/// statements and decisions here, so a test's individual actions and
/// assertions are outside what it claims, and a phase is a lifecycle the
/// probes never see.
pub(crate) fn owned_attribution_limitations(language: &str) -> Vec<FrontendLimitation> {
    vec![
        FrontendLimitation {
            id: format!("{language}-phase-linkage-aggregate"),
            scopes: vec![FrontendLimitationScope::Phase],
            reason:
                "probes record what a test reached, not which of its setup, body or teardown phases reached it"
                    .into(),
        },
        FrontendLimitation {
            id: format!("{language}-action-linkage-unavailable"),
            scopes: vec![FrontendLimitationScope::Action],
            reason: "there is no general application-action lifecycle to link coverage to".into(),
        },
        FrontendLimitation {
            id: format!("{language}-assertion-linkage-unavailable"),
            scopes: vec![FrontendLimitationScope::Assertion],
            reason:
                "coverage is attributed to the test that reached the code, not to the assertion that checked it"
                    .into(),
        },
    ]
}

pub(crate) fn exact_per_test() -> FrontendAttribution {
    FrontendAttribution {
        run: AttributionPrecision::Exact,
        worker: AttributionPrecision::Exact,
        test: AttributionPrecision::Exact,
        retry: AttributionPrecision::Exact,
        phase: AttributionPrecision::Aggregate,
        // Supercov measures statements and decisions here, not the individual
        // actions or assertions inside a test.
        action: AttributionPrecision::Unavailable,
        assertion: AttributionPrecision::Unavailable,
    }
}

/// Makes one record of those that share a name, among the ones `repeats`
/// takes: the union of what they reached, and failed where one of them did.
///
/// A Go test binary runs each test several times when told to (`-count=3`,
/// `-cpu 1,4`), and each JVM a build forks records a class's own work anew.
pub(crate) fn merge_repeated(
    evidence: &mut OwnedEvidence,
    repeats: impl Fn(&OwnedTestEvidence) -> bool,
) {
    let mut names = FastSet::default();
    let once = evidence
        .tests
        .iter()
        .filter(|test| repeats(test))
        .all(|test| names.insert(test.name.as_str()));
    if once {
        return;
    }
    let mut first = BTreeMap::<String, usize>::new();
    let mut kept = Vec::<OwnedTestEvidence>::with_capacity(evidence.tests.len());
    std::mem::take(&mut evidence.tests)
        .into_iter()
        .for_each(|test| {
            let place = kept.len();
            let at = if repeats(&test) {
                *first.entry(test.name.clone()).or_insert(place)
            } else {
                place
            };
            let Some(into) = kept.get_mut(at) else {
                kept.push(test);
                return;
            };
            into.probes.merge(test.probes);
            into.vectors.extend(test.vectors);
            into.unattributed |= test.unattributed;
            if ended(&test.status) > ended(&into.status) {
                into.status = test.status;
            }
        });
    kept.iter_mut().for_each(|test| {
        let mut seen = FastSet::default();
        test.vectors.retain(|vector| seen.insert(*vector));
    });
    evidence.tests = kept;
}

/// Which of two ends stands for a test that had both: a failure, then a pass.
pub(crate) fn ended(status: &str) -> u8 {
    match status.trim_start_matches("setup:") {
        "failed" => 2,
        "passed" => 1,
        _ => 0,
    }
}

/// Merge what several processes recorded into one run's evidence.
///
/// Both owned frontends need this, because both run a suite as more than one
/// process: `go test` builds a binary per package, and a multi-module JVM
/// build forks a JVM per module. Probe indices are project-wide, so run-wide
/// totals are a union of equal-length arrays, and test records simply
/// accumulate — each belongs to exactly the process that produced it.
pub fn merge_evidence(parts: Vec<OwnedEvidence>) -> OwnedEvidence {
    let mut merged = OwnedEvidence::default();
    for part in parts {
        if merged.global.len() < part.global.len() {
            merged.global.resize(part.global.len(), 0);
        }
        for (slot, value) in merged.global.iter_mut().zip(part.global) {
            *slot |= value;
        }
        if merged.widths.len() < part.widths.len() {
            merged.widths.resize(part.widths.len(), 0);
            merged
                .decision_vectors
                .resize(part.widths.len(), Vec::new());
        }
        for (id, width) in part.widths.into_iter().enumerate() {
            merged.widths[id] = merged.widths[id].max(width);
        }
        for (id, keys) in part.decision_vectors.into_iter().enumerate() {
            let seen = &mut merged.decision_vectors[id];
            for key in keys {
                if !seen.contains(&key) {
                    seen.push(key);
                }
            }
        }
        merged.tests.extend(part.tests);
    }
    merged
}

/// A short, stable identity derived from what makes the thing itself, so two
/// runs of the same test agree on what to call it.
fn stable_id(prefix: &str, values: &[&str]) -> String {
    crate::stable_ids::prefixed(prefix, values)
}

/// The obligation each probe answers for, by id.
struct Obligations {
    /// Every obligation, sorted.
    ids: Arc<[String]>,
    /// Each probe's obligation, by its place among them. A test names what
    /// it reached in order: sorting places is quicker than sorting names.
    of_probe: Vec<Option<u32>>,
}

impl Obligations {
    fn reached<'p>(&self, probes: impl Iterator<Item = &'p u32>) -> Hits {
        let mut reached = Marks::new(self.ids.len());
        probes
            .filter_map(|probe| self.of_probe.get(*probe as usize).copied().flatten())
            .for_each(|place| reached.mark(place));
        Hits::at(&self.ids, reached.ordered())
    }
}

fn obligations(probes: &BTreeMap<u64, GoProbe>) -> Obligations {
    let mut named = probes
        .iter()
        .filter_map(|(id, probe)| {
            let obligation = match &probe.target {
                GoProbeTarget::Statement { id } | GoProbeTarget::Function { id } => id,
                GoProbeTarget::Alternative { alternative, .. } => alternative,
                GoProbeTarget::Comparison { .. }
                | GoProbeTarget::Operation { .. }
                | GoProbeTarget::End { .. } => {
                    return None;
                }
            };
            Some((obligation, *id as u32))
        })
        .collect::<Vec<_>>();
    named.sort_unstable();
    let mut ids = Vec::<String>::new();
    let slots = probes.keys().next_back().map_or(0, |last| last + 1);
    let mut of_probe = vec![None; slots as usize];
    named.into_iter().for_each(|(obligation, probe)| {
        if ids.last() != Some(obligation) {
            ids.push(obligation.clone());
        }
        of_probe[probe as usize] = Some(ids.len() as u32 - 1);
    });
    Obligations {
        ids: ids.into(),
        of_probe,
    }
}

/// Each value probe's site, by probe id, and whether it is an operation's.
fn comparison_sites(probes: &BTreeMap<u64, GoProbe>) -> FastMap<u32, (String, bool)> {
    probes
        .iter()
        .filter_map(|(id, probe)| match &probe.target {
            GoProbeTarget::Comparison { site } => Some((*id as u32, (site.clone(), false))),
            GoProbeTarget::Operation { site } => Some((*id as u32, (site.clone(), true))),
            _ => None,
        })
        .collect()
}

/// An operation probe's bits as the outcomes of each of its alternatives:
/// `<site>#0` (bits 16, 32) and `<site>#1` (64, 128), `same` or `differs`.
fn operation_outcomes(site: &str, bits: u32) -> Vec<crate::coverage_report::ComparisonSnapshot> {
    (0..2)
        .filter_map(|alternative| {
            let shift = 2 * alternative;
            let outcomes = [(16 << shift, "same"), (32 << shift, "differs")]
                .into_iter()
                .filter(|(bit, _)| bits & bit != 0)
                .map(|(_, outcome)| outcome.to_owned())
                .collect::<Vec<_>>();
            (!outcomes.is_empty()).then(|| crate::coverage_report::ComparisonSnapshot {
                id: format!("{site}#{alternative}"),
                outcomes,
            })
        })
        .collect()
}

/// The relations a comparison probe's bits say its operands were seen in.
fn relations(bits: u32) -> Vec<String> {
    [(1, "lt"), (2, "eq"), (4, "gt"), (8, "unordered")]
        .into_iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|(_, relation)| relation.to_owned())
        .collect()
}

fn snapshot(
    evidence: &OwnedTestEvidence,
    manifest: &CoverageManifest,
    obligations: &Obligations,
    sites: &FastMap<u32, (String, bool)>,
    phase: &str,
) -> RuntimeSnapshot {
    // The whole snapshot is one phase's, so it names the phase instead of
    // writing an event per hit and per vector: the analysis reads it exactly
    // as those events, and they were most of an owned run's evidence.
    let mut by_decision: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
    for vector in &evidence.vectors {
        by_decision
            .entry(vector.decision)
            .or_default()
            .push(vector.key);
    }
    let decisions = by_decision
        .into_iter()
        .filter_map(|(index, keys)| {
            let meta = manifest.decisions.get(index as usize)?;
            let width = meta.conditions.len() as u8;
            Some(DecisionSnapshot {
                id: meta.id.clone(),
                vectors: keys.iter().map(|key| unpack_vector(*key, width)).collect(),
            })
        })
        .collect();
    let comparisons = evidence
        .probes
        .iter()
        .filter_map(|(probe, bits)| Some((sites.get(probe)?, *bits)))
        .flat_map(|((site, operation), bits)| {
            if *operation {
                operation_outcomes(site, bits)
            } else {
                vec![crate::coverage_report::ComparisonSnapshot {
                    id: site.clone(),
                    outcomes: relations(bits),
                }]
            }
        })
        .collect();
    RuntimeSnapshot {
        decisions,
        hits: obligations.reached(evidence.probes.keys()),
        events: Vec::new(),
        logicals: Vec::new(),
        comparisons,
        phase_id: Some(phase.to_owned()),
    }
}

pub struct OwnedFrontendRun {
    pub declaration: FrontendRunDeclaration,
    pub request: CoverageReportRequest,
    pub tests: usize,
}

impl OwnedFrontendRun {
    /// The archive a run publishes: what the numbers mean, who produced them,
    /// the obligations they are measured against, and one record per test.
    pub fn archive_entries(&self) -> Vec<EvidenceArchiveEntry> {
        let model = PersistedCoverageModel::from_declaration(
            self.request
                .coverage_model
                .as_ref()
                .expect("an owned frontend always declares a coverage model"),
        )
        .expect("owned coverage models are contract-valid");
        // The two that grow with the project, side by side.
        let (manifest, results) = crate::threads::both(
            || serde_json::to_vec(&self.request.manifest).expect("plain data serializes"),
            || {
                crate::evidence_archive::test_result_entries(
                    &self.request.manifest,
                    &self.request.raw_results,
                )
            },
        );
        let mut entries = vec![
            EvidenceArchiveEntry {
                path: "coverage-model.json".into(),
                contents: serde_json::to_vec(&model).expect("plain data serializes"),
            },
            EvidenceArchiveEntry {
                path: "frontend.json".into(),
                contents: serde_json::to_vec(&self.declaration).expect("plain data serializes"),
            },
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: manifest,
            },
        ];
        entries.extend(results);
        entries
    }
}

/// Build the report request from what the run recorded.
///
/// A test the runner reported but that announced nothing still becomes a
/// result, with no coverage. Dropping it would make a suite look smaller than
/// it is, and a test that ran without reaching any measured line is a fact
/// worth seeing rather than an absence worth hiding.
/// Everything a report needs about one run of one owned frontend.
pub struct OwnedRunInputs<'a> {
    pub declaration: FrontendRunDeclaration,
    /// The label runtime events carry, so a reader can tell which frontend
    /// produced them.
    pub manifest: &'a CoverageManifest,
    pub probes: &'a BTreeMap<u64, GoProbe>,
    pub evidence: &'a OwnedEvidence,
    pub outcomes: &'a [OwnedTestOutcome],
    pub run_id: &'a str,
    pub generated_at: &'a str,
    pub test_exit_code: i32,
    /// What the numbers mean. Carried rather than inferred from the language,
    /// so a frontend cannot quietly inherit another's claims.
    pub coverage_model: CoverageModelDeclaration,
}

/// Build the report request from what the run recorded.
///
/// A test the runner reported but that announced nothing still becomes a
/// result, with no coverage. Dropping it would make a suite look smaller than
/// it is, and a test that ran without reaching any measured line is a fact
/// worth seeing rather than an absence worth hiding.
///
/// Callers refuse a run in which no test announced itself and nothing was
/// reached, so there is always a result: a test's, or the background record
/// holding what no test could claim.
pub fn build_frontend_run(inputs: OwnedRunInputs) -> OwnedFrontendRun {
    let OwnedRunInputs {
        declaration,
        manifest,
        probes,
        evidence,
        outcomes,
        run_id,
        generated_at,
        test_exit_code,
        coverage_model,
    } = inputs;
    // The runner every result claims must be one the declaration names: a
    // result attributed to a runner nobody declared is a result nothing can
    // say the precision of, and the reader refuses it rather than guess.
    let default_runner = declaration
        .runners
        .first()
        .expect("every owned frontend declares its runner")
        .runner
        .clone();
    let declared = declaration
        .runners
        .iter()
        .map(|runner| runner.runner.as_str())
        .collect::<BTreeSet<_>>();
    let source = declaration.frontend_version.clone();
    let by_probe = obligations(probes);
    let sites = comparison_sites(probes);
    let recorded = evidence
        .tests
        .iter()
        .map(|test| ((test.package.clone(), test.name.clone()), test))
        .collect::<BTreeMap<_, _>>();
    let empty = OwnedTestEvidence::default();
    let mut raw_results = crate::threads::parallel_map(outcomes, |outcome| {
        // By its package where the evidence names one: a test of the
        // same name in another package is another test.
        let test = recorded
            .get(&(outcome.package.clone(), outcome.name.clone()))
            .or_else(|| recorded.get(&(String::new(), outcome.name.clone())))
            .copied()
            .unwrap_or(&empty);
        // A test nothing could be credited to takes no hits at all, and
        // says so. Handing it the record's probes would be worse than
        // wrong: the runtime gives an unattributed record none, so the
        // result would read as a test that reached nothing.
        let test = if outcome.attributed { test } else { &empty };
        let test_id = format!("{}::{}", outcome.package, outcome.name);
        let phase = test_phase(&test_id);
        let role = if outcome.setup { "setup" } else { "test" };
        let provenance = TestProvenance {
            // What the record says, when the frontend declares it. A JVM
            // project can run JUnit and TestNG in one JVM, and a result
            // naming the wrong one would claim it was attributed by a
            // lifecycle that never saw it.
            runner: if declared.contains(outcome.runner.as_str()) {
                outcome.runner.clone()
            } else {
                default_runner.clone()
            },
            kind: crate::test_kind::from_tags(&test.tags)
                .unwrap_or("unit")
                .into(),
            project: Some(outcome.package.clone()),
            source: source.clone(),
            tags: test.tags.clone(),
        };
        // A skipped test that reached nothing had nothing to do: with a phase
        // it would count among the tests whose evidence was lost.
        let idle = outcome.status == "skipped" && test.probes.is_empty() && test.vectors.is_empty();
        RawTestResult {
            duration_ms: test.duration_ms,
            span: None,
            scope: Some(ExecutionScope {
                version: 1,
                run_id: run_id.to_owned(),
                // The unit that ran as its own process: a Go test binary
                // is built per package, and a JVM suite is one JVM. A
                // worker identity the reader can trust is what lets it
                // accept exact attribution at all.
                worker_id: outcome.package.clone(),
                test_id: test_id.clone(),
                test_key: stable_id("owned-test", &[&outcome.package, &outcome.name]),
                retry: 0,
                attempt_id: stable_id(
                    "owned-attempt",
                    &[run_id, &outcome.package, &outcome.name, "0"],
                ),
            }),
            test_id: Some(test_id),
            test: outcome.name.clone(),
            test_file: outcome.file.clone(),
            title: None,
            retry: Some(0),
            status: Some(outcome.status.clone()),
            expected_status: None,
            flaky: false,
            provenance: provenance.clone(),
            role: role.into(),
            attribution: if outcome.attributed {
                crate::coverage_report::ATTRIBUTION_EXACT
            } else {
                crate::coverage_report::ATTRIBUTION_RUN_WIDE
            }
            .into(),
            // Every event a probe produces belongs to the test body: the
            // runtime binds coverage at the test boundary and knows
            // nothing of setup or teardown. One declared phase says
            // exactly that, and leaves the events with somewhere real to
            // point rather than at a phase nobody declared.
            phases: (!idle)
                .then(|| CoveragePhase {
                    id: phase.clone(),
                    kind: role.into(),
                    operation: format!("{} {}", provenance.runner, outcome.name),
                    source: outcome.file.clone(),
                    caused_by_phase_id: None,
                    started_at_ms: 0,
                    ended_at_ms: None,
                    status: Some(outcome.status.clone()),
                    error: None,
                })
                .into_iter()
                .collect(),
            runtime: (!idle)
                .then(|| snapshot(test, manifest, &by_probe, &sites, &phase))
                .into_iter()
                .collect(),
            browser: Vec::new(),
            server: Vec::new(),
        }
    });
    // Everything the run reached that no test claimed.
    //
    // A Go test that calls t.Parallel() is deliberately left unattributed:
    // probes are a store into one shared array, so what it reaches while
    // others run beside it cannot be credited to it. The declaration says that
    // coverage still counts run-wide -- and until now nothing carried it, so a
    // suite written the way Go suites are written measured almost nothing and
    // was told nothing about why. samber/lo calls t.Parallel() 1606 times.
    //
    // It is recorded as its own record, under a role that is not a test,
    // holding only what the tests did not claim: reached, by nobody nameable.
    // By bit, not by slot: a comparison probe's slot holds the relations its
    // operands were seen in, and an Example that saw them equal where every
    // claimed test saw them apart left an `eq` no test claimed. Dropping it
    // called btree's `len(n.children) > 0` to `>=` not infected, though
    // `ExampleBTreeG` kills it.
    let mut claimed = vec![0; evidence.global.len()];
    // Where nothing was counted for the whole run there is nothing to claim.
    let tests = evidence
        .tests
        .iter()
        .filter(|_| !evidence.global.is_empty());
    let attributed = tests.filter(|test| !test.unattributed);
    attributed
        .flat_map(|test| test.probes.iter())
        .for_each(|(probe, bits)| {
            let claimed = claimed.get_mut(*probe as usize);
            claimed.into_iter().for_each(|claimed| *claimed |= bits);
        });
    let unclaimed = evidence
        .global
        .iter()
        .zip(claimed)
        .enumerate()
        .map(|(index, (mask, claimed))| (index as u32, mask & !claimed))
        .filter(|(_, left)| *left != 0)
        .collect::<Probes>();
    if !unclaimed.is_empty() {
        // Whether this counts as coverage turns on whether it was produced by
        // something that passed, which is the same rule every test record
        // obeys: a failing test's coverage is not evidence that anything
        // works. Here the producers cannot be named individually, so the
        // question is asked of the run: if every test passed, everything this
        // holds was produced by a passing test. If any failed, there is no
        // telling which of this came from it, and none of it counts.
        let status = if test_exit_code == 0 {
            "passed"
        } else {
            "failed"
        };
        let test_id = format!("{}::background", declaration.language);
        let phase = test_phase(&test_id);
        let background = OwnedTestEvidence {
            duration_ms: None,
            package: String::new(),
            name: "background".into(),
            status: "unknown".into(),
            runner: String::new(),
            tags: Vec::new(),
            // This record is where unattributed coverage goes; it is not
            // itself a test whose coverage went elsewhere.
            unattributed: false,
            probes: unclaimed,
            vectors: Vec::new(),
        };
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            scope: Some(ExecutionScope {
                version: 1,
                run_id: run_id.to_owned(),
                worker_id: "background".into(),
                test_id: test_id.clone(),
                test_key: stable_id("owned-background", &[run_id]),
                retry: 0,
                attempt_id: stable_id("owned-background-attempt", &[run_id]),
            }),
            test_id: Some(test_id),
            test: "execution no test could be credited with".into(),
            test_file: None,
            title: None,
            retry: Some(0),
            status: Some(status.into()),
            expected_status: None,
            flaky: false,
            provenance: TestProvenance {
                runner: default_runner.clone(),
                kind: "background".into(),
                project: None,
                source: source.clone(),
                tags: Vec::new(),
            },
            role: "background".into(),
            attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
            phases: vec![CoveragePhase {
                id: phase.clone(),
                kind: "background".into(),
                operation: "execution outside any test".into(),
                source: None,
                caused_by_phase_id: None,
                started_at_ms: 0,
                ended_at_ms: Some(0),
                status: Some(status.into()),
                error: None,
            }],
            runtime: vec![snapshot(&background, manifest, &by_probe, &sites, &phase)],
            browser: Vec::new(),
            server: Vec::new(),
        });
    }

    // A declaration naming a runner that produced nothing claims something the
    // run did not do, and the reader refuses it — rightly. A JVM frontend can
    // drive JUnit and TestNG, but any one project usually runs one of them, so
    // the run declares the ones it actually observed.
    let observed = raw_results
        .iter()
        .map(|result| result.provenance.runner.as_str())
        .collect::<BTreeSet<_>>();
    let mut declaration = declaration;

    // What the manifest says could not be measured, the declaration has to
    // name too: the reader checks that the two agree, so a limitation cannot
    // appear in one and be missing from the other. The ids are derived per
    // obligation from the file and the node, so a static declaration could
    // never have listed them and this is the only place that knows them.
    declaration.structural_limitations = manifest
        .limitations
        .iter()
        .map(|limitation| {
            limitation["id"]
                .as_str()
                .expect("an owned frontend names each limitation")
                .to_owned()
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // Every result names a declared runner -- its own where declared, the
    // first declared otherwise -- and there is at least one result, so this
    // always keeps a runner.
    declaration
        .runners
        .retain(|runner| observed.contains(runner.runner.as_str()));
    OwnedFrontendRun {
        declaration,
        tests: raw_results.len(),
        request: CoverageReportRequest {
            run_id: run_id.to_owned(),
            manifest: manifest.clone(),
            raw_results,
            generated_at: generated_at.to_owned(),
            coverage_model: Some(coverage_model),
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(test_exit_code)),
        },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rebuilding_probes_also_works_with_either_list_empty() {
        let mut probes = Probes::from_iter([(9, 4)]);
        probes.replace_with_arms(&[(1, 8), (3, 16)], &[]);
        assert_eq!(&*probes, &[(1, 8), (3, 16)]);
        probes.replace_with_arms(&[], &[1, 2]);
        assert_eq!(&*probes, &[(1, ARM_TAKEN), (2, ARM_TAKEN)]);
        probes.replace_with_arms(&[], &[]);
        assert!(probes.is_empty());
    }

    #[test]
    fn probes_are_in_order_and_each_once() {
        let mut probes = Probes::from_iter([(5, 1), (2, 1), (5, 2)]);
        assert_eq!(probes[..], [(2, 1), (5, 2)]);
        probes.merge([(5, 1), (9, 4), (2, 1), (5, 4)]);
        assert_eq!(probes[..], [(2, 1), (5, 7), (9, 4)]);
        probes.merge([(10, 1)]);
        assert_eq!(Vec::from_iter(probes.keys()), [&2, &5, &9, &10]);
    }

    #[test]
    fn vectors_are_given_their_decisions_place_in_the_manifest() {
        let vector = |decision| PackedVector { decision, key: 5 };
        let mut evidence = OwnedEvidence {
            tests: vec![OwnedTestEvidence {
                vectors: vec![vector(9), vector(3), vector(4)],
                ..OwnedTestEvidence::default()
            }],
            ..OwnedEvidence::default()
        };
        order_decisions(&mut evidence, &[3, 9]);
        assert_eq!(evidence.tests[0].vectors, [vector(1), vector(0)]);
    }

    /// Two probes of one obligation name it once, in the ids' order whatever
    /// the probes' is, and a decision the manifest has not is left out.
    #[test]
    fn a_snapshot_names_each_obligation_once_and_only_known_decisions() {
        let probe = |id, name: &str| {
            let target = GoProbeTarget::Statement { id: name.into() };
            (
                id,
                GoProbe {
                    id,
                    target,
                    at: 0,
                    by: Vec::new(),
                },
            )
        };
        let probes = BTreeMap::from([probe(1, "s.b"), probe(2, "s.a"), probe(3, "s.b")]);
        let evidence = OwnedTestEvidence {
            probes: Probes::from_iter([(1, 2), (2, 2), (3, 2)]),
            vectors: vec![PackedVector {
                decision: 7,
                key: 5,
            }],
            ..Default::default()
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: Vec::new(),
            points: Vec::new(),
            branches: Vec::new(),
            limitations: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let read = snapshot(
            &evidence,
            &manifest,
            &obligations(&probes),
            &FastMap::default(),
            "phase",
        );
        assert_eq!(read.hits, ["s.a", "s.b"]);
        assert!(read.decisions.is_empty());
    }

    #[test]
    fn an_end_reached_is_its_vector_and_the_arm_it_took() {
        let probe = |id, target| {
            (
                id,
                GoProbe {
                    id,
                    target,
                    at: 0,
                    by: Vec::new(),
                },
            )
        };
        let arm = |name: &str| GoProbeTarget::Alternative {
            branch: "b".into(),
            alternative: name.into(),
        };
        let end = |vector, alternative| GoProbeTarget::End {
            decision: 0,
            vector,
            alternative,
        };
        let probes = BTreeMap::from([
            probe(1, arm("b.true")),
            probe(2, arm("b.false")),
            probe(3, end(0b01, 2)),
            probe(4, end(0b11, 1)),
        ]);
        let mut evidence = OwnedEvidence {
            // Both ends reached in the run, one of them by the test.
            global: vec![0, 0, 0, 2, 2],
            tests: vec![OwnedTestEvidence {
                duration_ms: None,
                probes: Probes::from_iter([(3, 2)]),
                ..Default::default()
            }],
            widths: vec![2],
            decision_vectors: vec![Vec::new()],
        };
        read_ends(&mut evidence, &probes);
        assert_eq!(evidence.global, [0, 2, 2, 0, 0]);
        assert_eq!(evidence.tests[0].probes, Probes::from_iter([(2, 2)]));
        assert_eq!(
            evidence.tests[0].vectors,
            [PackedVector {
                decision: 0,
                key: 0b01
            }]
        );
        // What no test ran is read the same.
        let mut background = OwnedEvidence {
            global: vec![0, 0, 0, 2, 0],
            ..Default::default()
        };
        read_ends(&mut background, &probes);
        assert_eq!(background.global, [0, 0, 2, 0, 0]);

        // Both ends, in reverse arm order. Keep the surrounding bits,
        // overwrite an arm's own probe, and preserve the order of vectors.
        let mixed = [(0, 8), (1, 4), (3, 2), (4, 2), (5, 16)];
        let untouched = [(0, 8), (5, 16)];
        let mut run = OwnedEvidence {
            tests: [mixed.as_slice(), &untouched]
                .map(|hits| OwnedTestEvidence {
                    probes: hits.iter().copied().collect(),
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        };
        read_ends(&mut run, &probes);
        assert_eq!(
            run.tests[0].probes,
            Probes::from_iter([(0, 8), (1, 2), (2, 2), (5, 16)])
        );
        assert_eq!(
            run.tests[0]
                .vectors
                .iter()
                .map(|v| v.key)
                .collect::<Vec<_>>(),
            [0b01, 0b11]
        );
        assert_eq!(run.tests[1].probes, Probes::from_iter(untouched));
        assert!(run.tests[1].vectors.is_empty());
        let before = run.tests.clone();
        read_ends(&mut run, &BTreeMap::new());
        assert_eq!(run.tests, before);
    }

    /// One without a store of its own was reached wherever one that says so
    /// was, by a test and in the run.
    #[test]
    fn a_probe_said_by_others_is_reached_with_any_of_them() {
        let probe = |id, by: &[u64]| {
            let target = GoProbeTarget::Statement {
                id: format!("s.{id}"),
            };
            let by = by.to_vec();
            (
                id,
                GoProbe {
                    id,
                    target,
                    at: 0,
                    by,
                },
            )
        };
        let probes = BTreeMap::from([
            probe(1, &[3, 4]),
            probe(2, &[4]),
            probe(3, &[]),
            probe(4, &[]),
        ]);
        let test = |reached: &[u32]| OwnedTestEvidence {
            probes: reached.iter().map(|probe| (*probe, 2)).collect(),
            ..Default::default()
        };
        let mut evidence = OwnedEvidence {
            global: vec![0, 0, 0, 2, 0],
            tests: vec![test(&[3]), test(&[3, 4]), test(&[])],
            ..Default::default()
        };
        read_ends(&mut evidence, &probes);
        assert_eq!(evidence.global, [0, 2, 0, 2, 0]);
        let reached = evidence
            .tests
            .iter()
            .map(|test| test.probes.keys().copied().collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(reached, [vec![1, 3], vec![1, 2, 3, 4], vec![]]);
        // A run whose array is shorter has reached none of the rest.
        let mut short = OwnedEvidence {
            global: vec![0],
            ..Default::default()
        };
        read_ends(&mut short, &probes);
        assert_eq!(short.global, [0]);
    }

    #[test]
    fn each_owned_evidence_error_says_what_failed() {
        assert_eq!(
            OwnedEvidenceError::Truncated("header").to_string(),
            "Coverage evidence ended in the middle of its header"
        );
    }

    use super::*;

    fn write(values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn an_unevaluated_condition_is_absent_rather_than_false() {
        // The distinction the whole measurement rests on. `a && b` with `a`
        // false says nothing about `b`; recording it as false would claim it
        // had been tested, and independence would be judged from a fact that
        // never happened.
        let short_circuited = unpack_vector(0b01, 2);
        assert_eq!(short_circuited.values, [Some(false), None]);
        assert!(!short_circuited.outcome);

        let both = unpack_vector(0b11 | (0b11 << 24) | (1 << 48), 2);
        assert_eq!(both.values, [Some(true), Some(true)]);
        assert!(both.outcome);

        // A condition evaluated and false is Some(false), which is a different
        // vector from the one above.
        let first_false = unpack_vector(0b11 | (0b01 << 24), 2);
        assert_eq!(first_false.values, [Some(true), Some(false)]);
    }

    #[test]
    fn a_test_carries_the_tags_its_framework_gave_it() {
        let mut bytes = Vec::new();
        let mut put = |value: u64| bytes.extend_from_slice(&value.to_le_bytes());
        put(0); // no probes
        put(1); // one test
        let text = |bytes: &mut Vec<u8>, value: &str| {
            bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        };
        text(&mut bytes, "ShopTest.discounts()");
        text(&mut bytes, "passed");
        bytes.extend_from_slice(&0_u64.to_le_bytes()); // attributed
        text(&mut bytes, "junit-platform");
        bytes.extend_from_slice(&3_u64.to_le_bytes());
        for tag in ["api", "e2e", "api"] {
            text(&mut bytes, tag);
        }
        for value in [0_u64, 0, 0] {
            // no probes, no vectors, no decisions
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let evidence = read_evidence(&bytes).unwrap();
        assert_eq!(evidence.tests[0].tags, ["api", "e2e"]);
        assert_eq!(evidence.tests[0].runner, "junit-platform");
    }

    #[test]
    fn packed_jvm_pairs_read_like_the_original_words() {
        // Three probes, one test with no strings, two ends of one decision.
        let header = write(&[3, 1, 0, 130, 1, 0, 0, 0, 0, 0]);
        let table = write(&[1, 2, 2, 1, 257]);
        let mut words = header.clone();
        words.extend(write(&[2, 0, 1, 2, 130, 2, 0, 1, 0, 257]));
        words.extend(&table);
        let mut bytes = b"SCVJVP01".to_vec();
        bytes.extend(&header);
        for (length, data) in [
            (u64::MAX, &[][..]),
            (6, &[0, 0x80, 0x80, 0x80, 0x80, 0x10][..]),
        ] {
            let mut damaged = bytes.clone();
            damaged.extend(write(&[length]));
            damaged.extend(data);
            assert!(matches!(
                read_evidence(&damaged),
                Err(OwnedEvidenceError::Truncated("test probes"))
            ));
        }
        bytes.extend(write(&[5]));
        let second = bytes.len() + 2;
        bytes.extend([0, 1, 2, 0x82, 1]);
        bytes.extend(write(&[5]));
        bytes.extend([0, 1, 0, 0x81, 2]);
        bytes.extend(table);
        assert_eq!(
            read_evidence(&bytes).unwrap(),
            read_evidence(&words).unwrap()
        );
        for cut in 0..bytes.len() {
            assert!(read_evidence(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        for invalid in [0, 3] {
            bytes[second] = invalid;
            assert!(read_evidence(&bytes).is_err());
        }
    }

    #[test]
    fn packed_numbers_end_inside_their_own_list_and_fit_their_slots() {
        let block = |bytes: &[u8]| {
            let mut list = write(&[bytes.len() as u64]);
            list.extend(bytes);
            list.extend(write(&[1, 0]));
            let mut cursor = Cursor {
                bytes: &list,
                offset: 0,
            };
            cursor.packed("test probes", |id, bits| {
                Some((id, u32::try_from(bits).ok()?))
            })
        };
        let largest = [0xff, 0xff, 0xff, 0xff, 15];
        let first = [largest.as_slice(), &[1]].concat();
        assert_eq!(block(&first).unwrap(), [(u32::MAX, 1)]);
        assert!(block(&[&first[..], &[1, 1]].concat()).is_err());
        assert!(block(&[0x80, 0x80, 0x80, 0x80, 0x10, 1]).is_err());
        assert!(block(&[1, 0x80, 0x80, 0x80, 0x80, 0x10]).is_err());
        assert!(block(&[1, 0x80, 0]).is_err());
        assert!(block(&[1]).is_err());
        assert!(block(&[1, 0x81]).is_err());
        assert!(block(&[0xff; 10]).is_err());
        assert_eq!(
            unsigned(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1][..]),
            Some(u64::MAX)
        );
        assert!(block(&[]).unwrap().is_empty());
    }

    #[test]
    fn a_truncated_file_is_refused_rather_than_read_short() {
        // A run killed part way through has partial evidence. Reading what
        // survived and reporting it as complete would understate coverage as
        // though it were a fact about the tests.
        let full = write(&[2, 0, 2, 1, 4, u64::from_le_bytes(*b"Test\0\0\0\0"), 0, 0, 0]);
        for cut in [0, 8, 16, 24, 32] {
            assert!(
                read_evidence(&full[..cut.min(full.len())]).is_err(),
                "a file cut at {cut} bytes must not decode"
            );
        }
        assert!(matches!(
            read_evidence(&write(&[5, 1])),
            Err(OwnedEvidenceError::Truncated("probe totals"))
        ));
    }

    /// A file holding every part -- probe totals, a test with tags, probes
    /// and vectors, a decision table -- cut at any byte is refused.
    #[test]
    fn a_file_cut_anywhere_is_refused() {
        let mut bytes = Vec::new();
        let put = |bytes: &mut Vec<u8>, value: u64| bytes.extend_from_slice(&value.to_le_bytes());
        let text = |bytes: &mut Vec<u8>, value: &str| {
            bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        };
        put(&mut bytes, 1); // one probe
        put(&mut bytes, 1);
        put(&mut bytes, 1); // one test
        text(&mut bytes, "t");
        text(&mut bytes, "passed");
        put(&mut bytes, 0);
        text(&mut bytes, "node:test");
        put(&mut bytes, 1);
        text(&mut bytes, "unit");
        put(&mut bytes, 1); // one probe hit
        put(&mut bytes, 0);
        put(&mut bytes, 1);
        put(&mut bytes, 1); // one vector
        put(&mut bytes, 0);
        put(&mut bytes, 0b01);
        put(&mut bytes, 1); // one decision
        put(&mut bytes, 2);
        put(&mut bytes, 1);
        put(&mut bytes, 0b01);
        let whole = read_evidence(&bytes).unwrap();
        assert_eq!(whole.tests[0].tags, ["unit"]);
        for cut in 0..bytes.len() {
            assert!(read_evidence(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn a_run_nothing_could_be_attributed_to_is_still_a_run() {
        // A Go package where every test calls `t.Parallel()` announces no test
        // by design: probes are a store into one shared array, so what a test
        // reaches while others run beside it cannot be credited to it. The
        // coverage is real and has no owner, and refusing the run over that
        // discarded a fully measured package -- lines, branches and MC/DC
        // alike -- which is how an idiomatic Go suite came to publish nothing
        // at all.
        let evidence = OwnedEvidence {
            global: vec![1],
            ..OwnedEvidence::default()
        };
        let manifest = CoverageManifest {
            metrics: None,
            decisions: Vec::new(),
            points: vec![crate::coverage_report::PointMeta {
                id: "go:statement:one".into(),
                kind: crate::coverage_analysis::PointKind::Statement,
                file: "lib.go".into(),
                line: 1,
                column: 1,
                source: "return 1".into(),
                label: None,
            }],
            branches: Vec::new(),
            limitations: Vec::new(),
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let probes = BTreeMap::from([(
            0_u64,
            GoProbe {
                id: 0,
                target: GoProbeTarget::Statement {
                    id: "go:statement:one".into(),
                },
                at: 0,
                by: Vec::new(),
            },
        )]);
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &probes,
            evidence: &evidence,
            outcomes: &[],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: go_coverage_model(),
        });
        assert_eq!(run.tests, 1, "the one record is what nobody could claim");
        assert_eq!(run.request.raw_results[0].role, "background");
        assert_eq!(
            run.request.raw_results[0].status.as_deref(),
            Some("passed"),
            "it counts as coverage because the run passed"
        );
        let failed = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &probes,
            evidence: &evidence,
            outcomes: &[],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 1,
            coverage_model: go_coverage_model(),
        });
        assert_eq!(
            failed.request.raw_results[0].status.as_deref(),
            Some("failed"),
            "a failing run cannot say a passing test produced it"
        );
    }

    #[test]
    fn each_declaration_says_what_its_runner_can_and_cannot_attribute() {
        // The JVM's differs in substance, not just in name: it lists TestNG as
        // a gap because TestNG is not a platform engine, and parallel
        // execution as another.
        let jvm = jvm_declaration();
        let jvm_runner = &jvm.runners[0];
        assert_eq!(jvm_runner.runner, "junit-platform");
        let gaps = jvm_runner
            .limitations
            .iter()
            .map(|limitation| limitation.id.as_str())
            .collect::<Vec<_>>();
        assert!(
            gaps.contains(&"junit-platform-parallel-execution"),
            "{gaps:?}"
        );
        // TestNG is a runner of its own rather than a gap in another: it is
        // not a platform engine, so it reports through its own listener.
        let named = jvm
            .runners
            .iter()
            .map(|runner| runner.runner.as_str())
            .collect::<Vec<_>>();
        assert_eq!(named, ["junit-platform", "ant-junit", "testng"]);
    }

    #[test]
    fn the_declaration_says_what_go_can_and_cannot_attribute() {
        // A frontend that overstates its precision is worse than one that
        // admits a gap: the report would present guesses as measurements.
        let declared = go_declaration();
        let runner = &declared.runners[0];
        assert_eq!(runner.execution_model, ExecutionModel::SerialInProcess);
        assert_eq!(runner.attribution.test, AttributionPrecision::Exact);
        assert_eq!(
            runner.attribution.assertion,
            AttributionPrecision::Unavailable
        );
        let gaps = runner
            .limitations
            .iter()
            .map(|limitation| limitation.id.as_str())
            .collect::<Vec<_>>();
        assert!(gaps.contains(&"go-parallel-tests"), "{gaps:?}");
        // And every precision below Exact is accounted for, which is what the
        // contract requires before a reader will accept the run at all.
        for gap in [
            "go-phase-linkage-aggregate",
            "go-action-linkage-unavailable",
            "go-assertion-linkage-unavailable",
        ] {
            assert!(gaps.contains(&gap), "{gaps:?}");
        }
    }

    #[test]
    fn a_test_nothing_can_credit_is_named_without_being_handed_the_run() {
        // This is the whole of the fix in one place. A test that called
        // `t.Parallel()` is announced by name and with its real outcome, and a
        // record for it exists -- but the probes in that record are a store
        // into one shared array, so they are whatever ran beside it. Handing
        // them over would read as a measurement of this test, which is the
        // failure the run-wide label exists to prevent: it must take no hits
        // at all and say why, while the test beside it keeps its own.
        let manifest = CoverageManifest {
            metrics: None,
            decisions: Vec::new(),
            points: vec![
                crate::coverage_report::PointMeta {
                    id: "go:statement:one".into(),
                    kind: crate::coverage_analysis::PointKind::Statement,
                    file: "lib.go".into(),
                    line: 1,
                    column: 1,
                    source: "return 1".into(),
                    label: None,
                },
                crate::coverage_report::PointMeta {
                    id: "go:statement:two".into(),
                    kind: crate::coverage_analysis::PointKind::Statement,
                    file: "lib.go".into(),
                    line: 2,
                    column: 1,
                    source: "return 2".into(),
                    label: None,
                },
            ],
            branches: Vec::new(),
            limitations: Vec::new(),
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let probes = BTreeMap::from([
            (
                0_u64,
                GoProbe {
                    id: 0,
                    target: GoProbeTarget::Statement {
                        id: "go:statement:one".into(),
                    },
                    at: 0,
                    by: Vec::new(),
                },
            ),
            (
                1_u64,
                GoProbe {
                    id: 1,
                    target: GoProbeTarget::Statement {
                        id: "go:statement:two".into(),
                    },
                    at: 0,
                    by: Vec::new(),
                },
            ),
        ]);
        // Both records hold probes. Only one of them owns what it holds.
        let evidence = OwnedEvidence {
            global: vec![1, 1],
            tests: vec![
                OwnedTestEvidence {
                    duration_ms: None,
                    package: String::new(),
                    name: "TestSerial".into(),
                    status: "passed".into(),
                    runner: String::new(),
                    tags: Vec::new(),
                    unattributed: false,
                    probes: Probes::from_iter([(0, 1)]),
                    vectors: Vec::new(),
                },
                OwnedTestEvidence {
                    duration_ms: None,
                    package: String::new(),
                    name: "TestParallel".into(),
                    status: "passed".into(),
                    runner: String::new(),
                    tags: Vec::new(),
                    unattributed: true,
                    probes: Probes::from_iter([(0, 1), (1, 1)]),
                    vectors: Vec::new(),
                },
                OwnedTestEvidence {
                    duration_ms: None,
                    name: "p#<class setup>".into(),
                    status: "passed".into(),
                    probes: Probes::from_iter([(0, 1)]),
                    ..OwnedTestEvidence::default()
                },
            ],
            ..OwnedEvidence::default()
        };
        let outcome = |name: &str, attributed| OwnedTestOutcome {
            name: name.into(),
            runner: String::new(),
            package: "example.com/p".into(),
            file: Some("p/x_test.go".into()),
            status: "passed".into(),
            attributed,
            setup: false,
        };
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &probes,
            evidence: &evidence,
            outcomes: &[
                outcome("TestSerial", true),
                outcome("TestParallel", false),
                OwnedTestOutcome {
                    setup: true,
                    ..outcome("p#<class setup>", true)
                },
            ],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: go_coverage_model(),
        });

        let result = |name: &str| {
            run.request
                .raw_results
                .iter()
                .find(|result| result.test == name)
                .unwrap_or_else(|| panic!("{name} is missing from the run"))
        };
        let serial = result("TestSerial");
        assert_eq!(
            serial.attribution,
            crate::coverage_report::ATTRIBUTION_EXACT
        );
        assert_eq!(
            serial.runtime[0].hits,
            ["go:statement:one"],
            "a test that ran alone keeps what it reached"
        );

        let parallel = result("TestParallel");
        assert_eq!(
            parallel.attribution,
            crate::coverage_report::ATTRIBUTION_RUN_WIDE,
            "it ran, and what it reached belongs to the run rather than to it"
        );
        assert_eq!(
            parallel.status.as_deref(),
            Some("passed"),
            "unattributed is not unknown: the runner said how it ended"
        );
        assert!(
            parallel.runtime[0].hits.is_empty(),
            "it was handed the record's probes and they are not its own: {:?}",
            parallel.runtime[0].hits
        );

        // A test class's own work: a setup, not a test, in a setup phase.
        let setup = result("p#<class setup>");
        assert_eq!(setup.role, "setup");
        assert_eq!(setup.phases[0].kind, "setup");
        assert_eq!(setup.runtime[0].hits, ["go:statement:one"]);
    }

    #[test]
    fn a_test_the_runner_saw_but_that_recorded_nothing_still_appears() {
        // Dropping it would make the suite look smaller than it is, and a test
        // that reached no measured line is a fact worth seeing.
        let manifest = CoverageManifest {
            metrics: None,
            decisions: Vec::new(),
            points: Vec::new(),
            branches: Vec::new(),
            limitations: Vec::new(),
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &BTreeMap::new(),
            evidence: &OwnedEvidence::default(),
            outcomes: &[OwnedTestOutcome {
                name: "TestSilent".into(),
                runner: String::new(),
                package: "example.com/p".into(),
                file: Some("p/x_test.go".into()),
                status: "passed".into(),
                attributed: true,
                setup: false,
            }],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: go_coverage_model(),
        });
        assert_eq!(run.tests, 1);
        let result = &run.request.raw_results[0];
        assert_eq!(result.test, "TestSilent");
        assert_eq!(result.test_id.as_deref(), Some("example.com/p::TestSilent"));
        assert!(result.runtime[0].hits.is_empty());
    }

    /// A skipped test that reached nothing has no phase whose evidence could
    /// be missing. One that reached something first has it.
    #[test]
    fn a_skipped_test_has_a_phase_where_it_reached_something() {
        let probes = Probes::from_iter([(3, 1)]);
        let vector = PackedVector {
            decision: 0,
            key: 5,
        };
        let phases = |status: &str, probes: Probes, vectors: Vec<PackedVector>| {
            let test = OwnedTestEvidence {
                name: "TestLater".into(),
                package: "p".into(),
                status: status.into(),
                duration_ms: None,
                runner: "go test".into(),
                tags: Vec::new(),
                unattributed: false,
                probes,
                vectors,
            };
            let run = build_frontend_run(OwnedRunInputs {
                declaration: go_declaration(),
                manifest: &CoverageManifest {
                    metrics: None,
                    decisions: Vec::new(),
                    points: Vec::new(),
                    branches: Vec::new(),
                    limitations: Vec::new(),
                    unmeasured: Vec::new(),
                    scope: None,
                    assertion_sites: Vec::new(),
                    probe_tables: Default::default(),
                },
                probes: &BTreeMap::new(),
                evidence: &OwnedEvidence {
                    tests: vec![test],
                    ..OwnedEvidence::default()
                },
                outcomes: &[OwnedTestOutcome {
                    name: "TestLater".into(),
                    runner: String::new(),
                    package: "p".into(),
                    file: None,
                    status: status.into(),
                    attributed: true,
                    setup: false,
                }],
                run_id: "run",
                generated_at: "now",
                test_exit_code: 0,
                coverage_model: go_coverage_model(),
            });
            let result = &run.request.raw_results[0];
            assert_eq!(result.phases.len(), result.runtime.len());
            result.phases.len()
        };
        assert_eq!(phases("skipped", Probes::default(), Vec::new()), 0);
        assert_eq!(phases("skipped", probes, Vec::new()), 1);
        assert_eq!(phases("skipped", Probes::default(), vec![vector]), 1);
        assert_eq!(phases("passed", Probes::default(), Vec::new()), 1);
    }

    #[test]
    fn a_relation_only_unclaimed_work_saw_is_the_background_s() {
        // A test saw the operands apart (`lt`), an Example nobody can claim
        // saw them equal: the run-wide record holds the `eq`.
        let manifest = CoverageManifest {
            metrics: None,
            decisions: Vec::new(),
            points: Vec::new(),
            branches: Vec::new(),
            limitations: Vec::new(),
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let probes = BTreeMap::from([(
            1,
            GoProbe {
                id: 1,
                target: GoProbeTarget::Comparison {
                    site: "a.go:3:9".into(),
                },
                at: 0,
                by: Vec::new(),
            },
        )]);
        let evidence = OwnedEvidence {
            global: vec![0, 1 | 2],
            tests: vec![OwnedTestEvidence {
                duration_ms: None,
                name: "TestA".into(),
                status: "passed".into(),
                probes: Probes::from_iter([(1, 1)]),
                ..Default::default()
            }],
            ..Default::default()
        };
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &probes,
            evidence: &evidence,
            outcomes: &[OwnedTestOutcome {
                name: "TestA".into(),
                runner: String::new(),
                package: String::new(),
                file: None,
                status: "passed".into(),
                attributed: true,
                setup: false,
            }],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: go_coverage_model(),
        });
        let outcomes = |index: usize| {
            run.request.raw_results[index].runtime[0].comparisons[0]
                .outcomes
                .clone()
        };
        assert_eq!(run.request.raw_results.len(), 2);
        assert_eq!(outcomes(0), ["lt"]);
        assert_eq!(outcomes(1), ["eq"]);
        assert!(run.request.raw_results[1].runtime[0].hits.is_empty());
    }

    #[test]
    fn tests_of_one_name_in_two_packages_keep_their_own_evidence() {
        // golang-lru has a `TestLRU` in its root package and another in
        // `simplelru`: keyed by name alone, one took the other's probes, and
        // the root package's code read as run by no test.
        let manifest = CoverageManifest {
            metrics: None,
            decisions: Vec::new(),
            points: Vec::new(),
            branches: Vec::new(),
            limitations: Vec::new(),
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let probes = [(1, "go:statement:root"), (2, "go:statement:simple")]
            .into_iter()
            .map(|(id, point)| {
                (
                    id,
                    GoProbe {
                        id,
                        target: GoProbeTarget::Statement { id: point.into() },
                        at: 0,
                        by: Vec::new(),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let test = |package: &str, probe: u32| OwnedTestEvidence {
            duration_ms: None,
            name: "TestLRU".into(),
            package: package.into(),
            status: "passed".into(),
            probes: Probes::from_iter([(probe, 2)]),
            ..Default::default()
        };
        let evidence = OwnedEvidence {
            global: vec![0, 2, 2],
            tests: vec![test(".", 1), test("simplelru", 2)],
            ..Default::default()
        };
        let outcome = |package: &str| OwnedTestOutcome {
            name: "TestLRU".into(),
            runner: String::new(),
            package: package.into(),
            file: None,
            status: "passed".into(),
            attributed: true,
            setup: false,
        };
        let run = build_frontend_run(OwnedRunInputs {
            declaration: go_declaration(),
            manifest: &manifest,
            probes: &probes,
            evidence: &evidence,
            outcomes: &[outcome("."), outcome("simplelru")],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: go_coverage_model(),
        });
        let hits = |index: usize| run.request.raw_results[index].runtime[0].hits.clone();
        assert_eq!(hits(0), ["go:statement:root"]);
        assert_eq!(hits(1), ["go:statement:simple"]);
    }

    #[test]
    fn both_owned_declarations_satisfy_the_contract_they_are_read_back_through() {
        // A declaration is written at publication and checked at read. The two
        // owned frontends once hardcoded a protocol version while the contract
        // moved on, so every Go and JVM run published cleanly and then failed
        // the moment anyone asked for its report.
        for declaration in [go_declaration(), jvm_declaration()] {
            let language = declaration.language.clone();
            supercov_contracts::validate_frontend_run_declaration(&declaration)
                .unwrap_or_else(|error| panic!("{language} declaration is unreadable: {error}"));
        }
    }
    #[test]
    fn merging_processes_unions_the_run_and_keeps_every_test() {
        let left = OwnedEvidence {
            global: vec![0b01, 0b00],
            tests: vec![OwnedTestEvidence {
                duration_ms: None,
                name: "TestA".into(),
                status: "passed".into(),
                ..Default::default()
            }],
            widths: vec![2],
            decision_vectors: vec![vec![0b01]],
        };
        let right = OwnedEvidence {
            global: vec![0b10, 0b10],
            tests: vec![OwnedTestEvidence {
                duration_ms: None,
                name: "TestB".into(),
                status: "failed".into(),
                ..Default::default()
            }],
            widths: vec![2],
            decision_vectors: vec![vec![0b01, 0b11]],
        };
        // A package whose process recorded nothing adds nothing.
        let merged = merge_evidence(vec![left, right, OwnedEvidence::default()]);
        // Run-wide totals are a union: a probe any package reached is reached.
        assert_eq!(merged.global, [0b11, 0b10]);
        // Tests accumulate, because each belongs to exactly one binary.
        assert_eq!(
            merged
                .tests
                .iter()
                .map(|test| test.name.as_str())
                .collect::<Vec<_>>(),
            ["TestA", "TestB"]
        );
        // And a vector seen in both packages is one vector, not two.
        assert_eq!(merged.decision_vectors, [vec![0b01, 0b11]]);
    }

    /// A test that ran several times is one record where its first was: every
    /// probe with every bit any run saw, each vector once, unattributed where
    /// any was, and failed where any failed, passed where any passed. One
    /// that ran once, or that is not asked for, stays as it is.
    #[test]
    fn the_runs_of_one_test_are_one_record() {
        let record =
            |name: &str, status: &str, probes: &[(u32, u32)], keys: &[u64]| OwnedTestEvidence {
                name: name.into(),
                status: status.into(),
                probes: probes.iter().copied().collect(),
                vectors: keys
                    .iter()
                    .map(|key| PackedVector {
                        decision: 1,
                        key: *key,
                    })
                    .collect(),
                ..Default::default()
            };
        let once = OwnedEvidence {
            tests: vec![
                record("A", "skipped", &[], &[]),
                record("B", "passed", &[(1, 1)], &[3, 3]),
            ],
            ..Default::default()
        };
        let mut evidence = once.clone();
        merge_repeated(&mut evidence, |_| true);
        assert_eq!(evidence, once);
        let mut evidence = OwnedEvidence {
            tests: vec![
                record("A", "skipped", &[(1, 1)], &[7]),
                record("other", "passed", &[(9, 1)], &[]),
                record("A", "passed", &[(1, 2), (2, 2)], &[7, 8]),
                record("other", "passed", &[(9, 2)], &[]),
                OwnedTestEvidence {
                    unattributed: true,
                    ..record("A", "failed", &[], &[])
                },
                record("A", "passed", &[(2, 1)], &[]),
            ],
            ..Default::default()
        };
        merge_repeated(&mut evidence, |test| test.name != "other");
        assert_eq!(
            evidence.tests,
            [
                OwnedTestEvidence {
                    unattributed: true,
                    ..record("A", "failed", &[(1, 3), (2, 3)], &[7, 8])
                },
                record("other", "passed", &[(9, 1)], &[]),
                record("other", "passed", &[(9, 2)], &[]),
            ]
        );
    }

    /// Whatever one byte or one count of a transport says, reading it returns
    /// evidence or an error: never a panic, an overflow or a huge allocation.
    #[test]
    fn no_damaged_byte_or_count_makes_the_reader_panic() {
        let mut valid = Vec::new();
        let mut put = |value: u64| valid.extend_from_slice(&value.to_le_bytes());
        put(0);
        put(1);
        let text = |bytes: &mut Vec<u8>, value: &str| {
            bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        };
        text(&mut valid, "ShopTest.discounts()");
        text(&mut valid, "passed");
        valid.extend_from_slice(&0_u64.to_le_bytes());
        text(&mut valid, "junit-platform");
        valid.extend_from_slice(&1_u64.to_le_bytes());
        text(&mut valid, "api");
        for value in [0_u64, 0, 0] {
            valid.extend_from_slice(&value.to_le_bytes());
        }
        read_evidence(&valid).unwrap();
        let started = std::time::Instant::now();
        for offset in 0..valid.len() {
            for value in [0xff_u8, 0x01] {
                let mut damaged = valid.clone();
                damaged[offset] = if damaged[offset] == value { 0 } else { value };
                let _ = read_evidence(&damaged);
            }
        }
        for word in (0..valid.len()).step_by(8) {
            let mut damaged = valid.clone();
            let end = (word + 8).min(damaged.len());
            damaged[word..end].fill(0xff);
            let _ = read_evidence(&damaged);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
