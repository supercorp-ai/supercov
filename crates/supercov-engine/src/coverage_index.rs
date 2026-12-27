//! Typed coverage columns stored in the immutable query-index container.
//!
//! This is not a serialized report. Records contain fixed-width values and
//! checked references into an interned UTF-8 string table. New query surfaces
//! add sections without forcing existing readers to parse unrelated data.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use supercov_contracts::COVERAGE_MODEL_SCHEMA_VERSION;

use crate::{
    coverage_analysis::{
        CoverageCount, CoverageSummary, McdcVector, find_witnesses_for_conditions,
    },
    coverage_report::{
        CoverageModel, CoverageReport, CoverageView, TransportStats, coverage_summary_for_tests,
    },
    interned::{Id, IdList},
    query_index::{QueryIndex, QueryIndexError, QueryIndexSection},
};

pub const SECTION_STRING_BYTES: u32 = 1;
pub const SECTION_STRINGS: u32 = 2;
pub const SECTION_STRING_RELATIONS: u32 = 3;
pub const SECTION_VIEW_SUMMARIES: u32 = 10;
pub const SECTION_FILE_GAPS: u32 = 11;
pub const SECTION_DECISION_GAPS: u32 = 12;
pub const SECTION_DIMENSIONS: u32 = 13;
pub const SECTION_PROJECTIONS: u32 = 14;
pub const SECTION_SCOPE_ENTRIES: u32 = 15;
pub const SECTION_CONFIDENCE: u32 = 16;
pub const SECTION_LINES: u32 = 17;
pub const SECTION_TEST_SUMMARIES: u32 = 18;
pub const SECTION_PHASE_SUMMARIES: u32 = 19;
pub const SECTION_ANCHORS: u32 = 20;
pub const SECTION_TEST_RETRIES: u32 = 21;
pub const SECTION_TEST_ATTEMPTS: u32 = 22;
pub const SECTION_TEST_LINES: u32 = 23;
pub const SECTION_TEST_HITS: u32 = 24;
pub const SECTION_TEST_DECISIONS: u32 = 25;
pub const SECTION_TEST_VECTORS: u32 = 26;
pub const SECTION_VECTOR_VALUES: u32 = 27;
pub const SECTION_HIT_METADATA: u32 = 28;
pub const SECTION_DECISION_METADATA: u32 = 29;
pub const SECTION_DECISION_DETAILS: u32 = 30;
pub const SECTION_DECISION_VECTOR_OBSERVATIONS: u32 = 31;
pub const SECTION_DECISION_CONDITIONS: u32 = 32;
pub const SECTION_LIMITATIONS: u32 = 33;
pub const SECTION_COVERAGE_MODEL: u32 = 34;
/// Weak mutation: whether the run listed its mutants, and which set.
pub const SECTION_MUTATION: u32 = 35;
/// Each file's mutants by status, and where its mutants start.
pub const SECTION_MUTATION_FILES: u32 = 36;
/// One record per mutant, a file's together, in order of position.
pub const SECTION_MUTANTS: u32 = 37;
/// The text the three sections above refer to.
pub const SECTION_MUTANT_TEXT: u32 = 38;

const STRING_RECORD_SIZE: usize = 16;
const SUMMARY_RECORD_SIZE: usize = 176;
const FILE_GAP_RECORD_SIZE: usize = 200;
const DECISION_GAP_RECORD_SIZE: usize = 96;
const DIMENSION_RECORD_SIZE: usize = 192;
const PROJECTION_RECORD_SIZE: usize = 544;
const SCOPE_ENTRY_RECORD_SIZE: usize = 96;
const CONFIDENCE_RECORD_SIZE: usize = 96;
const LINE_RECORD_SIZE: usize = 80;
const TEST_SUMMARY_RECORD_SIZE: usize = 64;
const PHASE_SUMMARY_RECORD_SIZE: usize = 64;
const ANCHOR_RECORD_SIZE: usize = 64;
const TEST_RETRY_RECORD_SIZE: usize = 16;
const TEST_ATTEMPT_RECORD_SIZE: usize = 24;
const TEST_LINE_RECORD_SIZE: usize = 24;
const TEST_HIT_RECORD_SIZE: usize = 16;
const TEST_DECISION_RECORD_SIZE: usize = 32;
const TEST_VECTOR_RECORD_SIZE: usize = 24;
const HIT_METADATA_RECORD_SIZE: usize = 64;
const DECISION_METADATA_RECORD_SIZE: usize = 64;
const DECISION_DETAIL_RECORD_SIZE: usize = 64;
const DECISION_VECTOR_OBSERVATION_RECORD_SIZE: usize = 64;
const DECISION_CONDITION_RECORD_SIZE: usize = 64;
const LIMITATION_RECORD_SIZE: usize = 64;
const COVERAGE_MODEL_RECORD_SIZE: usize = 48;
const MUTATION_RECORD_SIZE: usize = 16;
const MUTATION_FILE_RECORD_SIZE: usize = 40;
const MUTANT_RECORD_SIZE: usize = 104;
const NO_STRING: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverageViewId {
    All = 0,
    Passed = 1,
    Failed = 2,
}

impl CoverageViewId {
    /// The view's name, as filters and replies write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }
}

impl TryFrom<u8> for CoverageViewId {
    type Error = CoverageIndexError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::All),
            1 => Ok(Self::Passed),
            2 => Ok(Self::Failed),
            _ => Err(CoverageIndexError::InvalidRecord("coverage view")),
        }
    }
}

#[derive(Debug)]
pub enum CoverageIndexError {
    Container(QueryIndexError),
    InvalidRecord(&'static str),
    InvalidUtf8,
    SizeOverflow,
}

impl From<QueryIndexError> for CoverageIndexError {
    fn from(value: QueryIndexError) -> Self {
        Self::Container(value)
    }
}

impl std::fmt::Display for CoverageIndexError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Container(error) => write!(formatter, "{error}"),
            Self::InvalidRecord(reason) => write!(formatter, "invalid coverage index: {reason}"),
            Self::InvalidUtf8 => write!(formatter, "invalid UTF-8 in coverage index"),
            Self::SizeOverflow => write!(formatter, "coverage index exceeds format limits"),
        }
    }
}

impl std::error::Error for CoverageIndexError {}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// A field of a record. Every record the reader takes is exactly its kind's
/// size -- [`CoverageIndex::new`] refuses an index whose sizes differ -- and
/// every field lies inside it, so a read cannot run past the record.
fn get_u32(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        record[offset..offset + 4]
            .try_into()
            .expect("a field lies inside its record"),
    )
}

fn get_u64(record: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        record[offset..offset + 8]
            .try_into()
            .expect("a field lies inside its record"),
    )
}

/// A length or offset as the index stores it: lossless, `usize` being at
/// most 64 bits.
fn usize_u64(value: usize) -> u64 {
    value as u64
}

/// A count or id the index stores in 32 bits. No index holds 2^32 of
/// anything: four billion strings alone would not fit in memory to write.
fn usize_u32(value: usize) -> u32 {
    u32::try_from(value).expect("an index holds fewer than 2^32 of each record")
}

/// A 64-bit count of a run of strings, stored in 32 bits, as `usize_u32`.
fn u64_u32(value: u64) -> u32 {
    u32::try_from(value).expect("an index holds fewer than 2^32 of each record")
}

/// A stored 64-bit number as a length or offset: lossless on the 64-bit
/// targets Supercov builds for (`lib.rs`).
fn get_usize(record: &[u8], offset: usize) -> usize {
    get_u64(record, offset) as usize
}

#[derive(Default)]
struct StringTable {
    // The lookup and the output order share the same allocation, even
    // for the millions of phase names used just once per view.
    ids: crate::interned::FastMap<Id, u32>,
    strings: Vec<Id>,
    // Keep each allocation alive: its address can then identify repeated Id
    // references without hashing the same long test name for every line.
    shared_ids: crate::interned::FastMap<usize, (Id, u32)>,
}

#[derive(Default)]
struct StringRelations {
    values: Vec<u32>,
    /// Where each distinct run already sits. Readers reach a run only through
    /// the (offset, count) pair the record stores, so two records naming the
    /// same run can share one copy of it and nothing downstream can tell.
    interned: crate::interned::FastMap<Vec<u32>, (u64, u64)>,
    /// Where a list several records of a view name lies, by its address,
    /// each held so that no other list can have it: found without looking up
    /// its ids again.
    lists: Lists,
}

type Lists = crate::interned::FastMap<usize, (IdList, (u64, u64))>;

impl StringRelations {
    /// Append a run of interned strings, or point at an identical one already
    /// stored.
    ///
    /// The same run is named over and over: a filtered view repeats the whole
    /// relation of the view it filters, and one list of tests covers many
    /// lines of the file they exercise. Appending each time made this the
    /// largest section in the container -- 61 MB of a 210 MB index, 15.3
    /// million entries -- for a number of distinct runs far smaller.
    fn push(
        &mut self,
        values: impl IntoIterator<Item = impl AsRef<str>>,
        strings: &mut StringTable,
    ) -> (u64, u64) {
        let mut run = Vec::new();
        for value in values {
            run.push(strings.intern(value.as_ref()));
        }
        self.push_run(run)
    }

    fn push_ids(&mut self, values: &IdList, strings: &mut StringTable) -> (u64, u64) {
        let address = values.as_ptr() as usize;
        if let Some((_, place)) = self.lists.get(&address) {
            return *place;
        }
        let ids = values.iter().map(|value| strings.intern_shared(value));
        let run = ids.collect();
        let place = self.push_run(run);
        self.lists.insert(address, (values.clone(), place));
        place
    }

    fn push_run(&mut self, run: Vec<u32>) -> (u64, u64) {
        if let Some(found) = self.interned.get(&run) {
            return *found;
        }
        let offset = usize_u64(self.values.len());
        let count = usize_u64(run.len());
        self.values.extend_from_slice(&run);
        self.interned.insert(run, (offset, count));
        (offset, count)
    }

    fn section(self) -> QueryIndexSection {
        let mut bytes = Vec::with_capacity(self.values.len() * 4);
        bytes.extend(self.values.iter().flat_map(|value| value.to_le_bytes()));
        QueryIndexSection {
            kind: SECTION_STRING_RELATIONS,
            record_size: 4,
            count: usize_u64(bytes.len() / 4),
            bytes,
        }
    }
}

impl StringTable {
    fn intern_shared(&mut self, value: &Id) -> u32 {
        let allocation = value.as_str().as_ptr() as usize;
        if let Some((_, id)) = self.shared_ids.get(&allocation) {
            return *id;
        }
        // Different allocations of identical text still use the same string
        // table entry, including IDs built outside the report's interner.
        let id = self.intern_with(value, || value.clone());
        self.shared_ids.insert(allocation, (value.clone(), id));
        id
    }

    fn intern(&mut self, value: &str) -> u32 {
        self.intern_with(value, || Id::from(value))
    }

    fn intern_with(&mut self, value: &str, own: impl FnOnce() -> Id) -> u32 {
        if let Some(id) = self.ids.get(value) {
            return *id;
        }
        let id = usize_u32(self.strings.len());
        let name = own();
        self.ids.insert(name.clone(), id);
        self.strings.push(name);
        id
    }

    fn sections(self) -> [QueryIndexSection; 2] {
        drop((self.ids, self.shared_ids));
        let mut blob = Vec::with_capacity(self.strings.iter().map(|name| name.len()).sum());
        let mut records = Vec::with_capacity(self.strings.len() * STRING_RECORD_SIZE);
        // Every index interns its views' names, so there are strings.
        self.strings.iter().for_each(|string| {
            let offset = usize_u64(blob.len());
            let value = string.as_bytes();
            let length = usize_u32(value.len());
            blob.extend_from_slice(value);
            let mut record = [0_u8; STRING_RECORD_SIZE];
            put_u64(&mut record, 0, offset);
            put_u32(&mut record, 8, length);
            records.extend_from_slice(&record);
        });
        [
            QueryIndexSection {
                kind: SECTION_STRING_BYTES,
                record_size: 0,
                count: usize_u64(blob.len()),
                bytes: blob,
            },
            QueryIndexSection {
                kind: SECTION_STRINGS,
                record_size: STRING_RECORD_SIZE as u32,
                count: usize_u64(records.len() / STRING_RECORD_SIZE),
                bytes: records,
            },
        ]
    }
}

fn put_count(bytes: &mut [u8], offset: usize, count: &CoverageCount) {
    put_u64(bytes, offset, usize_u64(count.covered));
    put_u64(bytes, offset + 8, usize_u64(count.total));
}

fn summary_record(
    id: CoverageViewId,
    view: &CoverageView,
    strings: &mut StringTable,
) -> [u8; SUMMARY_RECORD_SIZE] {
    let mut record = [0_u8; SUMMARY_RECORD_SIZE];
    record[0] = id as u8;
    record[1] = u8::from(view.summary.coverage_complete);
    record[2] = match view.summary.completeness_blocked {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    put_u32(&mut record, 4, strings.intern(&view.generated_at));
    put_u32(&mut record, 8, strings.intern(&view.variant));
    let values = [
        view.summary.decisions,
        view.summary.executed_decisions,
        view.summary.covered_decisions,
        view.summary.conditions,
        view.summary.covered_conditions,
    ];
    values
        .into_iter()
        .enumerate()
        .for_each(|(index, value)| put_u64(&mut record, 16 + index * 8, usize_u64(value)));
    for (index, count) in [
        &view.summary.lines,
        &view.summary.statements,
        &view.summary.functions,
        &view.summary.branches,
        &view.summary.decision_outcomes,
        &view.summary.condition_outcomes,
        &view.summary.value_selections,
    ]
    .into_iter()
    .enumerate()
    {
        put_count(&mut record, 56 + index * 16, count);
    }
    record
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedFileGap {
    #[serde(skip)]
    pub view: CoverageViewId,
    pub file: String,
    pub uncovered_lines: usize,
    pub uncovered_statements: usize,
    pub uncovered_functions: usize,
    pub missing_branches: usize,
    pub missing_mcdc_conditions: usize,
    pub measurement_limitations: usize,
    pub limitation_kinds: Vec<String>,
    pub covered_by_other_tests: IndexedGapDimensions,
    pub uncovered_everywhere: IndexedGapDimensions,
    /// What the file has to cover, and how much of it the selected tests do.
    /// The listing gave only what was missing, so no percentage could be
    /// worked out for a file, or summed for a directory.
    pub totals: IndexedGapDimensions,
    pub covered: IndexedGapDimensions,
    pub score: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedGapDimensions {
    pub lines: usize,
    pub statements: usize,
    pub functions: usize,
    pub branches: usize,
    pub mcdc_conditions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedDecisionGap {
    #[serde(skip)]
    pub view: CoverageViewId,
    #[serde(skip)]
    pub file: String,
    pub id: String,
    pub line: usize,
    pub column: usize,
    pub kind: String,
    pub conditions: usize,
    pub missing_conditions: usize,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageDimension {
    Kind = 0,
    Runner = 1,
    /// Every test together: one unnamed entry, what the tests cover between
    /// them. The run's total less this is what ran outside any test.
    Tests = 2,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedDimensionCoverage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    pub tests: usize,
    pub setups: usize,
    /// How many of `tests` the summary below actually describes. Where this is
    /// zero and `tests` is not, the dimension ran tests whose coverage nothing
    /// can narrow, and its summary describes none of them.
    pub attributed: usize,
    pub summary: CoverageSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedAttribution {
    pub browser_explicit: usize,
    pub browser_fallback: usize,
    pub server_explicit: usize,
    pub server_fallback: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedOutcomeCounts {
    pub passed: usize,
    pub failed: usize,
    pub flaky: usize,
    pub skipped: usize,
    pub timed_out: usize,
    pub interrupted: usize,
    pub unknown: usize,
    pub unstarted: usize,
    /// node:test's todo tests, which the runner counts on their own: neither
    /// passed nor failed, whatever their body did.
    pub todo: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedMeasurementKinds {
    #[serde(rename = "dynamic-code")]
    pub dynamic_code: usize,
    #[serde(rename = "semantic-safety")]
    pub semantic_safety: usize,
    #[serde(rename = "source-scope")]
    pub source_scope: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedMeasurement {
    pub complete: bool,
    pub limitations: usize,
    pub evidence_corruptions: usize,
    pub blocking: usize,
    /// Limitations that declare a boundary of the denominator rather than
    /// blocking measurement inside it.
    pub declared: usize,
    pub files: usize,
    pub by_kind: IndexedMeasurementKinds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedConfidenceLines {
    pub unexecuted: usize,
    pub executed: usize,
    pub action: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedSummaryConfidence {
    pub lines: IndexedConfidenceLines,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedCoverageModel {
    pub schema_version: u32,
    pub variant: String,
    pub name: String,
    pub completeness_meaning: String,
    pub measured: Vec<String>,
    pub not_measured: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedSourceScope {
    pub kind: String,
    pub language: String,
    pub model: String,
    pub mode: String,
    pub roots: Vec<String>,
    pub included: usize,
    pub excluded: usize,
    pub ambiguous: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedProjection {
    pub view: CoverageViewId,
    pub kind: Option<String>,
    pub runner: Option<String>,
    pub generated_at: String,
    pub summary: CoverageSummary,
    pub measurement: IndexedMeasurement,
    pub attribution: IndexedAttribution,
    pub transport: Option<TransportStats>,
    pub empty_evidence_tests: usize,
    pub first_empty_evidence_test: Option<String>,
    pub confidence: IndexedSummaryConfidence,
    pub files_with_gaps: usize,
    pub files_with_coverage_gaps: usize,
    pub tests: usize,
    pub setups: usize,
    pub test_outcomes: IndexedOutcomeCounts,
    pub source_scope: Option<IndexedSourceScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedScopeEntry {
    pub file: String,
    pub status: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_root: Option<String>,
    pub measurement_limitations: usize,
    pub limitation_kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedLine {
    pub file: String,
    pub line: usize,
    pub covered: bool,
    /// False when every obligation on the line was declined: the line stays
    /// addressable and carries its limitation, but it is neither covered nor
    /// uncovered.
    pub measured: bool,
    pub tests: Vec<String>,
    pub phases: Vec<String>,
    pub confidence: crate::coverage_report::CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedTestSummary {
    pub id: String,
    pub name: String,
    pub file: Option<String>,
    pub title: Option<String>,
    pub outcome: String,
    pub role: String,
    /// `exact`, or `run-wide` when this test ran and nothing can say what it
    /// reached. Read before any statement about this test's coverage: an
    /// empty hit set means "reached nothing" only under `exact`.
    pub attribution: String,
    pub provenance: crate::coverage_report::TestProvenance,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedPhaseSummary {
    pub id: String,
    pub kind: String,
    pub operation: String,
    pub source: Option<String>,
    pub test: String,
    pub status: Option<String>,
    pub caused_by_phase_id: Option<String>,
    pub lines: usize,
    pub decisions: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedAnchor {
    pub kind: String,
    pub id: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub covered: bool,
    pub conditions: Option<usize>,
    pub covered_conditions: Option<usize>,
    pub tests: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedTestDetail {
    pub summary: IndexedTestSummary,
    pub retries: Vec<usize>,
    pub attempts: Vec<crate::coverage_report::TestAttempt>,
    pub hits: Vec<String>,
    pub decisions: Vec<crate::coverage_report::TestDecisionResult>,
    pub lines: Vec<crate::coverage_report::SourceLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedHitMetadata {
    pub id: String,
    pub obligation: String,
    pub branch_kind: Option<String>,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub label: Option<String>,
    pub alternative: Option<String>,
    pub parent_id: Option<String>,
    pub source: String,
    pub tests: Vec<String>,
    /// How many tests reached it: `tests`' length where they are read.
    pub reached_by: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexedLimitation {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub reason: String,
    /// Whether this blocks measurement of the denominator, as opposed to
    /// declaring a boundary of it.
    pub blocking: bool,
}

#[derive(Default)]
struct MutableFileGap {
    uncovered_lines: usize,
    uncovered_statements: usize,
    uncovered_functions: usize,
    missing_branches: usize,
    missing_mcdc_conditions: usize,
    measurement_limitations: usize,
    limitation_mask: u32,
    covered_by_other_tests: [usize; 5],
    uncovered_everywhere: [usize; 5],
    totals: [usize; 5],
}

/// A limitation's file and kind.
fn limitation_kind(value: &serde_json::Value) -> (&str, &str) {
    let read = Limitation::read(value).expect(CHECKED);
    (read.file, read.kind)
}

fn includes_selected<T: AsRef<str>>(
    tests: &[T],
    selected: Option<&Selected>,
    covered: bool,
) -> bool {
    selected.map_or(covered, |selected| {
        tests.iter().any(|test| selected.contains(test.as_ref()))
    })
}

fn classify(
    gap: &mut MutableFileGap,
    dimension: usize,
    selected: Option<&Selected>,
    covered_overall: bool,
) {
    if selected.is_some() && covered_overall {
        gap.covered_by_other_tests[dimension] += 1;
    } else {
        gap.uncovered_everywhere[dimension] += 1;
    }
}

/// A file's gap, its name copied only the first time the file is met.
fn gap_for<'m>(
    files: &'m mut BTreeMap<String, MutableFileGap>,
    file: &str,
) -> &'m mut MutableFileGap {
    if !files.contains_key(file) {
        files.insert(file.to_owned(), MutableFileGap::default());
    }
    files.get_mut(file).expect("gap was inserted")
}

/// What the records assume of a view, checked before any record is written:
/// every limitation has each field the index stores, and every decision has
/// conditions and each vector it was seen with gives each of them a value.
fn check_view(view: &CoverageView) -> Result<(), CoverageIndexError> {
    for limitation in &view.limitations {
        Limitation::read(limitation)?;
    }
    for decision in &view.decisions {
        let width = decision.meta.conditions.len();
        if width == 0 {
            return Err(CoverageIndexError::InvalidRecord(
                "decision without conditions",
            ));
        }
        let mut vectors = decision.vectors.iter().chain(
            decision
                .vector_observations
                .iter()
                .map(|observation| &observation.vector),
        );
        if vectors.any(|vector| vector.values.len() != width) {
            return Err(CoverageIndexError::InvalidRecord("MC/DC vector width"));
        }
    }
    Ok(())
}

const CHECKED: &str = "a view is checked before any record is written";

fn file_gaps(
    view: &CoverageView,
    selected: Option<&Selected>,
) -> (Vec<(String, MutableFileGap)>, Vec<usize>) {
    let mut files = BTreeMap::<String, MutableFileGap>::new();
    for line in &view.lines {
        let gap = gap_for(&mut files, &line.file);
        gap.totals[0] += usize::from(line.measured);
        if line.measured && !includes_selected(&line.tests, selected, line.covered) {
            gap.uncovered_lines += 1;
            classify(gap, 0, selected, line.covered);
        }
    }
    for point in &view.points {
        let gap = gap_for(&mut files, &point.meta.file);
        if point.measured {
            gap.totals[match point.meta.kind {
                crate::coverage_analysis::PointKind::Statement => 1,
                crate::coverage_analysis::PointKind::Function => 2,
            }] += 1;
        }
        if point.measured && !includes_selected(&point.tests, selected, point.covered) {
            match point.meta.kind {
                crate::coverage_analysis::PointKind::Statement => {
                    gap.uncovered_statements += 1;
                    classify(gap, 1, selected, point.covered);
                }
                crate::coverage_analysis::PointKind::Function => {
                    gap.uncovered_functions += 1;
                    classify(gap, 2, selected, point.covered);
                }
            }
        }
    }
    for branch in &view.branches {
        let gap = gap_for(&mut files, &branch.meta.file);
        gap.totals[3] += branch.alternatives.len();
        for alternative in &branch.alternatives {
            if !includes_selected(&alternative.tests, selected, alternative.covered) {
                gap.missing_branches += 1;
                classify(gap, 3, selected, alternative.covered);
            }
        }
    }
    // Both kinds of gap records use the same selected witnesses. Keep the
    // missing count in decision order until the records are written.
    let mut missing = Vec::with_capacity(view.decisions.len());
    for decision in &view.decisions {
        let gap = gap_for(&mut files, &decision.meta.file);
        gap.totals[4] += decision.meta.conditions.len();
        let vectors = decision
            .vector_observations
            .iter()
            .filter(|observation| includes_selected(&observation.tests, selected, true))
            .map(|observation| observation.vector.clone())
            .collect::<Vec<_>>();
        let witnesses =
            find_witnesses_for_conditions(&vectors, decision.meta.conditions.len()).expect(CHECKED);
        let count = witnesses
            .iter()
            .enumerate()
            .filter(|(_, witness)| witness.is_none())
            .inspect(|(index, _)| classify(gap, 4, selected, decision.conditions[*index].covered))
            .count();
        gap.missing_mcdc_conditions += count;
        missing.push(count);
    }
    for limitation in &view.limitations {
        let (file, kind) = limitation_kind(limitation);
        let gap = files.entry(file.into()).or_default();
        gap.measurement_limitations += 1;
        gap.limitation_mask |= match kind {
            "dynamic-code" => 1,
            "semantic-safety" => 2,
            "source-scope" => 4,
            _ => 8,
        };
    }
    (files.into_iter().collect(), missing)
}

fn file_gap_record(
    view_id: CoverageViewId,
    file: &str,
    gap: &MutableFileGap,
    kind: Option<&str>,
    runner: Option<&str>,
    strings: &mut StringTable,
) -> [u8; FILE_GAP_RECORD_SIZE] {
    let mut record = [0_u8; FILE_GAP_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, strings.intern(file));
    for (index, value) in [
        gap.uncovered_lines,
        gap.uncovered_statements,
        gap.uncovered_functions,
        gap.missing_branches,
        gap.missing_mcdc_conditions,
        gap.measurement_limitations,
    ]
    .into_iter()
    .enumerate()
    {
        put_u64(&mut record, 8 + index * 8, usize_u64(value));
    }
    put_u32(&mut record, 56, gap.limitation_mask);
    let score = gap.uncovered_lines
        + gap.uncovered_functions * 2
        + gap.missing_branches * 2
        + gap.missing_mcdc_conditions * 3
        + gap.measurement_limitations * 3;
    put_u64(&mut record, 64, usize_u64(score));
    put_u32(
        &mut record,
        72,
        kind.map_or(NO_STRING, |value| strings.intern(value)),
    );
    put_u32(
        &mut record,
        76,
        runner.map_or(NO_STRING, |value| strings.intern(value)),
    );
    let mut put_each = |at: usize, values: [usize; 5]| {
        values
            .into_iter()
            .enumerate()
            .for_each(|(index, value)| put_u64(&mut record, at + index * 8, usize_u64(value)));
    };
    put_each(80, gap.covered_by_other_tests);
    put_each(120, gap.uncovered_everywhere);
    put_each(160, gap.totals);
    record
}

/// The tests a projection selects. Hashed: every line, point, branch and
/// vector of the view asks whether any of its tests is selected, once per
/// projection, and a tree of long test names answered each by comparing them.
type Selected = crate::interned::FastSet<String>;

/// The kind a file's coverage by every test together is filed under.
pub const ALL_TESTS: &str = "";

fn projections(view: &CoverageView) -> Vec<(Option<String>, Option<String>, Selected)> {
    let kinds = view
        .tests
        .iter()
        .map(|test| test.provenance.kind.clone())
        .collect::<BTreeSet<_>>();
    let runners = view
        .tests
        .iter()
        .map(|test| test.provenance.runner.clone())
        .collect::<BTreeSet<_>>();
    let mut selectors = Vec::new();
    for kind in &kinds {
        selectors.push((Some(kind.clone()), None));
    }
    for runner in &runners {
        selectors.push((None, Some(runner.clone())));
    }
    // Every test has a runner, so a kind comes with runners.
    selectors.extend(kinds.iter().flat_map(|kind| {
        runners
            .iter()
            .map(move |runner| (Some(kind.clone()), Some(runner.clone())))
    }));
    selectors
        .into_iter()
        .filter_map(|(kind, runner)| {
            let selected = view
                .tests
                .iter()
                .filter(|test| {
                    kind.as_ref()
                        .is_none_or(|value| test.provenance.kind == *value)
                        && runner
                            .as_ref()
                            .is_none_or(|value| test.provenance.runner == *value)
                })
                .map(|test| test.id.clone())
                .collect::<Selected>();
            (!selected.is_empty()).then_some((kind, runner, selected))
        })
        .collect()
}

fn decision_gap_record(
    view_id: CoverageViewId,
    decision: &crate::coverage_report::DecisionResult,
    missing: usize,
    kind: Option<&str>,
    runner: Option<&str>,
    strings: &mut StringTable,
) -> [u8; DECISION_GAP_RECORD_SIZE] {
    let mut record = [0_u8; DECISION_GAP_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(
        &mut record,
        4,
        kind.map_or(NO_STRING, |value| strings.intern(value)),
    );
    put_u32(
        &mut record,
        8,
        runner.map_or(NO_STRING, |value| strings.intern(value)),
    );
    put_u32(&mut record, 12, strings.intern(&decision.meta.id));
    put_u32(&mut record, 16, strings.intern(&decision.meta.file));
    put_u32(&mut record, 20, strings.intern(&decision.meta.kind));
    put_u32(
        &mut record,
        24,
        strings.intern(
            &decision
                .meta
                .source
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        ),
    );
    put_u64(&mut record, 32, usize_u64(decision.meta.line));
    put_u64(&mut record, 40, usize_u64(decision.meta.column));
    put_u64(&mut record, 48, usize_u64(decision.meta.conditions.len()));
    put_u64(&mut record, 56, usize_u64(missing));
    record
}

fn put_summary_payload(
    record: &mut [u8],
    flags_offset: usize,
    base: usize,
    summary: &CoverageSummary,
) {
    record[flags_offset] = u8::from(summary.coverage_complete);
    record[flags_offset + 1] = match summary.completeness_blocked {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    for (index, value) in [
        summary.decisions,
        summary.executed_decisions,
        summary.covered_decisions,
        summary.conditions,
        summary.covered_conditions,
    ]
    .into_iter()
    .enumerate()
    {
        put_u64(record, base + index * 8, usize_u64(value));
    }
    for (index, count) in [
        &summary.lines,
        &summary.statements,
        &summary.functions,
        &summary.branches,
        &summary.decision_outcomes,
        &summary.condition_outcomes,
        &summary.value_selections,
    ]
    .into_iter()
    .enumerate()
    {
        put_count(record, base + 40 + index * 16, count);
    }
}

/// `name` is the kind or the runner, and empty for every test together.
fn dimension_record(
    view_id: CoverageViewId,
    dimension: CoverageDimension,
    name: &str,
    value: &crate::coverage_report::DimensionCoverage,
    strings: &mut StringTable,
) -> [u8; DIMENSION_RECORD_SIZE] {
    let mut record = [0_u8; DIMENSION_RECORD_SIZE];
    record[0] = view_id as u8;
    record[1] = dimension as u8;
    put_u32(&mut record, 4, strings.intern(name));
    put_u64(&mut record, 8, usize_u64(value.tests));
    put_u64(&mut record, 16, usize_u64(value.setups));
    // Bytes 184..192 were reserved from the start and the reader refuses a
    // record that sets them, so this is an addition rather than a format
    // change: the record is the same 192 bytes it always was.
    put_u64(&mut record, 184, usize_u64(value.attributed));
    put_summary_payload(&mut record, 24, 32, &value.summary);
    record
}

/// A run's source scope: the files source discovery classified.
struct ScopeProjection<'a> {
    language: &'a str,
    model: &'a str,
    mode: &'a str,
    roots: Vec<String>,
    entries: &'a Vec<serde_json::Value>,
}

fn scope_projection<'a>(
    scope: Option<&'a serde_json::Value>,
    coverage_language: &'a str,
    coverage_model: &'a str,
) -> Result<Option<ScopeProjection<'a>>, CoverageIndexError> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    let object = scope
        .as_object()
        .ok_or(CoverageIndexError::InvalidRecord("coverage scope"))?;
    let mode = object
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .ok_or(CoverageIndexError::InvalidRecord("source-scope mode"))?;
    {
        let roots = object
            .get("roots")
            .and_then(serde_json::Value::as_array)
            .ok_or(CoverageIndexError::InvalidRecord("source-scope roots"))?
            .iter()
            .map(|root| {
                root.as_str()
                    .map(str::to_owned)
                    .ok_or(CoverageIndexError::InvalidRecord("source-scope root"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let entries = object
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .ok_or(CoverageIndexError::InvalidRecord("source-scope entries"))?;
        Ok(Some(ScopeProjection {
            language: coverage_language,
            model: coverage_model,
            mode,
            roots,
            entries,
        }))
    }
}

/// `scope` is the view's own, read once for all its projections.
/// What a projection's records need of its selection that reads every line,
/// point, branch and decision of the view, and no string: worked out for
/// every selection at once, each on its own thread, before the records that
/// intern strings in their order.
struct Projected {
    /// None where only the gaps are filed: the files every test together
    /// covers.
    summary: Option<CoverageSummary>,
    gaps: Vec<(String, MutableFileGap)>,
    missing: Vec<usize>,
}

impl Projected {
    fn of(view: &CoverageView, selected: Option<&Selected>, summarized: bool) -> Self {
        let (gaps, missing) = file_gaps(view, selected);
        Self {
            summary: summarized.then(|| {
                selected.map_or_else(
                    || view.summary.clone(),
                    |ids| {
                        coverage_summary_for_tests(view, &ids.iter().cloned().collect())
                            .expect(CHECKED)
                    },
                )
            }),
            gaps,
            missing,
        }
    }
}

/// A kind, runner and kind/runner pair can select the same tests. Compute
/// the gaps and summary once per distinct set of test IDs. Keep the whole
/// view (None) separate, and write every selector in its original order.
fn projected_all<'a>(
    view: &CoverageView,
    selections: impl IntoIterator<Item = (&'a Selected, bool)>,
) -> Vec<std::rc::Rc<Projected>> {
    // Every report starts with the whole view, even without any filters.
    let mut distinct: Vec<(Option<&Selected>, bool)> = vec![(None, true)];
    let order = selections
        .into_iter()
        .map(|(selected, summarized)| {
            if let Some(index) = distinct.iter().position(|(ids, _)| *ids == Some(selected)) {
                distinct[index].1 |= summarized;
                index
            } else {
                let index = distinct.len();
                distinct.push((Some(selected), summarized));
                index
            }
        })
        .collect::<Vec<_>>();
    std::thread::scope(|scope| {
        let workers = distinct
            .into_iter()
            .map(|(selected, summarized)| {
                crate::threads::spawn_scoped(scope, move || {
                    Projected::of(view, selected, summarized)
                })
            })
            .collect::<Vec<_>>();
        let results = workers
            .into_iter()
            .map(|worker| {
                std::rc::Rc::new(
                    worker
                        .join()
                        .expect("a projection is worked out without a panic"),
                )
            })
            .collect::<Vec<_>>();
        std::iter::once(0)
            .chain(order)
            .map(|index| results[index].clone())
            .collect()
    })
}

use crate::coverage_report::PhaseRow;

fn phase_rows<'a>(
    view: &'a CoverageView,
    rows: &'a [PhaseRow<'a>],
) -> impl Iterator<Item = PhaseRow<'a>> {
    rows.iter().cloned().chain(view.phases.iter().map(|phase| {
        PhaseRow {
            phase: &phase.phase,
            test: phase.test.clone(),
            lines: phase.lines.len(),
            vectors: phase
                .decisions
                .iter()
                .map(|decision| decision.vectors.len())
                .sum(),
            events: [
                phase.explicit_browser_events,
                phase.inferred_browser_events,
                phase.explicit_server_events,
                phase.inferred_server_events,
            ],
        }
    }))
}

fn projection_record(
    rows: &[PhaseRow<'_>],
    (view_id, view, scope): (CoverageViewId, &CoverageView, &Option<ScopeProjection<'_>>),
    (selected, projected): (Option<&Selected>, &Projected),
    kind: Option<&str>,
    runner: Option<&str>,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; PROJECTION_RECORD_SIZE] {
    let mut record = [0_u8; PROJECTION_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(
        &mut record,
        4,
        kind.map_or(NO_STRING, |value| strings.intern(value)),
    );
    put_u32(
        &mut record,
        8,
        runner.map_or(NO_STRING, |value| strings.intern(value)),
    );
    put_u32(&mut record, 12, strings.intern(&view.generated_at));

    record[2] = u8::from(scope.is_some());
    // The scope's kind: source discovery, the only one there is.
    record[3] = u8::from(scope.is_some());
    put_u32(
        &mut record,
        16,
        scope
            .as_ref()
            .map_or(NO_STRING, |scope| strings.intern(scope.mode)),
    );
    let roots = scope
        .as_ref()
        .map_or_else(Vec::new, |scope| scope.roots.clone());
    let (roots_offset, roots_count) = relations.push(roots, strings);
    put_u64(&mut record, 24, roots_offset);
    put_u32(&mut record, 32, u64_u32(roots_count));

    put_summary_payload(
        &mut record,
        36,
        40,
        projected
            .summary
            .as_ref()
            .expect("a projection's selection is summarized"),
    );

    let mut limitation_kinds = [0_usize; 3];
    let mut limitation_files = BTreeSet::new();
    for limitation in &view.limitations {
        let (file, kind) = limitation_kind(limitation);
        limitation_files.insert(file);
        match kind {
            "dynamic-code" => limitation_kinds[0] += 1,
            "semantic-safety" => limitation_kinds[1] += 1,
            "source-scope" => limitation_kinds[2] += 1,
            _ => {}
        }
    }
    let corrupt_records = view
        .transport
        .as_ref()
        .map_or(0, |value| value.corrupt_records);
    let corrupt_files = view
        .transport
        .as_ref()
        .map_or(0, |value| value.corrupt_files);
    // A limitation that declares a boundary of the denominator does not block
    // measurement inside it; corrupt evidence always does.
    let declared = view
        .limitations
        .iter()
        .filter(|limitation| !crate::coverage_report::blocking_limitation(limitation))
        .count();
    for (offset, value) in [
        (192, view.limitations.len()),
        (200, corrupt_records),
        (208, view.limitations.len() - declared + corrupt_records),
        (528, declared),
        (216, limitation_files.len() + corrupt_files),
        (224, limitation_kinds[0]),
        (232, limitation_kinds[1]),
        (240, limitation_kinds[2]),
    ] {
        put_u64(&mut record, offset, usize_u64(value));
    }

    let mut attribution = [0_usize; 4];
    for phase in phase_rows(view, rows)
        .filter(|phase| selected.is_none_or(|selected| selected.contains(phase.test.as_str())))
    {
        attribution = std::array::from_fn(|i| attribution[i] + phase.events[i]);
    }
    attribution
        .into_iter()
        .enumerate()
        .for_each(|(index, value)| put_u64(&mut record, 248 + index * 8, usize_u64(value)));

    // 304 and 312 held the lines and MC/DC conditions an assertion map
    // credited; reserved.
    let confidence_levels = ["unexecuted", "executed", "action"];
    confidence_levels
        .into_iter()
        .enumerate()
        .for_each(|(index, level)| {
            let count = view
                .lines
                .iter()
                .filter(|line| line.confidence.level == level)
                .count();
            put_u64(&mut record, 280 + index * 8, usize_u64(count));
        });

    let gaps = &projected.gaps;
    put_u64(
        &mut record,
        320,
        usize_u64(
            gaps.iter()
                .filter(|(_, gap)| {
                    gap.uncovered_lines > 0
                        || gap.uncovered_statements > 0
                        || gap.uncovered_functions > 0
                        || gap.missing_branches > 0
                        || gap.missing_mcdc_conditions > 0
                        || gap.measurement_limitations > 0
                })
                .count(),
        ),
    );
    put_u64(
        &mut record,
        328,
        usize_u64(
            gaps.iter()
                .filter(|(_, gap)| {
                    gap.uncovered_lines > 0
                        || gap.uncovered_statements > 0
                        || gap.uncovered_functions > 0
                        || gap.missing_branches > 0
                        || gap.missing_mcdc_conditions > 0
                })
                .count(),
        ),
    );

    let selected_tests = view
        .tests
        .iter()
        .filter(|test| selected.is_none_or(|selected| selected.contains(&test.id)))
        .collect::<Vec<_>>();
    put_u64(
        &mut record,
        336,
        usize_u64(
            selected_tests
                .iter()
                .filter(|test| test.role == "test")
                .count(),
        ),
    );
    put_u64(
        &mut record,
        344,
        usize_u64(
            selected_tests
                .iter()
                .filter(|test| test.role == "setup")
                .count(),
        ),
    );
    for (index, outcome) in [
        "passed",
        "failed",
        "flaky",
        "skipped",
        "timedOut",
        "interrupted",
        "unknown",
    ]
    .into_iter()
    .enumerate()
    {
        put_u64(
            &mut record,
            352 + index * 8,
            usize_u64(
                selected_tests
                    .iter()
                    .filter(|test| test.role == "test" && test.outcome == outcome)
                    .count(),
            ),
        );
    }
    put_u64(
        &mut record,
        520,
        usize_u64(
            selected_tests
                .iter()
                .filter(|test| test.role == "test" && test.outcome == "unstarted")
                .count(),
        ),
    );

    if let Some(transport) = &view.transport {
        record[1] = 1;
        for (index, value) in [
            transport.processes,
            transport.child_launches,
            transport.remote_launches,
            transport.workspace_capabilities,
            transport.scoped_server_records,
            transport.background_server_records,
            transport.corrupt_records,
            transport.corrupt_files,
        ]
        .into_iter()
        .enumerate()
        {
            put_u64(&mut record, 408 + index * 8, usize_u64(value));
        }
        put_u64(&mut record, 536, usize_u64(transport.guest_processes));
    }

    let phase_tests = view
        .phases
        .iter()
        .map(|phase| phase.test.as_str())
        .chain(rows.iter().map(|phase| phase.test.as_str()))
        .collect::<BTreeSet<_>>();
    let empty_tests = selected_tests
        .iter()
        .filter(|test| {
            // A test whose coverage went to the run reached what it
            // reached; that is not evidence gone missing.
            test.role == "test"
                && crate::coverage_report::coverage_is_its_own(&test.attribution)
                && test.lines.is_empty()
                && test.hits.is_empty()
                && test.decisions.is_empty()
                && phase_tests.contains(test.id.as_str())
        })
        .collect::<Vec<_>>();
    put_u64(&mut record, 472, usize_u64(empty_tests.len()));
    put_u32(
        &mut record,
        20,
        empty_tests
            .first()
            .map_or(NO_STRING, |test| strings.intern(&test.name)),
    );

    let entries = scope.as_ref().map(|scope| scope.entries);
    for (index, status) in ["included", "excluded", "ambiguous"]
        .into_iter()
        .enumerate()
    {
        put_u64(
            &mut record,
            480 + index * 8,
            usize_u64(entries.map_or(0, |entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        entry.get("status").and_then(serde_json::Value::as_str) == Some(status)
                    })
                    .count()
            })),
        );
    }
    put_u32(
        &mut record,
        504,
        scope
            .as_ref()
            .map_or(NO_STRING, |scope| strings.intern(scope.language)),
    );
    put_u32(
        &mut record,
        508,
        scope
            .as_ref()
            .map_or(NO_STRING, |scope| strings.intern(scope.model)),
    );
    // 512..518 held a compiler scope's unit and completeness; reserved.
    put_u32(&mut record, 512, NO_STRING);
    record
}

fn scope_entry_records(
    view_id: CoverageViewId,
    view: &CoverageView,
    strings: &mut StringTable,
) -> Result<Vec<[u8; SCOPE_ENTRY_RECORD_SIZE]>, CoverageIndexError> {
    // The view's projection record, written first, refused a scope with no
    // mode or entries (`scope_projection`): this one has both.
    let Some(scope) = &view.scope else {
        return Ok(Vec::new());
    };
    let entries = scope
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .expect("the projection record refused a scope with no entries");
    let mut limitations = BTreeMap::<&str, (usize, u32)>::new();
    // As the file table reads them: a kind of a language's own -- Go's
    // `loop-without-condition`, a file that does not parse -- is one more
    // limitation of its file, under a kind this table does not name. Go, Rust
    // and JVM runs record a scope now, and refusing such a kind here refused
    // the whole run.
    for limitation in &view.limitations {
        let (file, kind) = limitation_kind(limitation);
        let value = limitations.entry(file).or_default();
        value.0 += 1;
        value.1 |= match kind {
            "dynamic-code" => 1,
            "semantic-safety" => 2,
            "source-scope" => 4,
            _ => 8,
        };
    }
    entries
        .iter()
        .map(|entry| {
            let file = entry
                .get("file")
                .and_then(serde_json::Value::as_str)
                .ok_or(CoverageIndexError::InvalidRecord("source-scope file"))?;
            let status = entry
                .get("status")
                .and_then(serde_json::Value::as_str)
                .ok_or(CoverageIndexError::InvalidRecord("source-scope status"))?;
            let reason = entry
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .ok_or(CoverageIndexError::InvalidRecord("source-scope reason"))?;
            let package_root = entry
                .get("packageRoot")
                .map(|value| {
                    value.as_str().ok_or(CoverageIndexError::InvalidRecord(
                        "source-scope package root",
                    ))
                })
                .transpose()?;
            let mut record = [0_u8; SCOPE_ENTRY_RECORD_SIZE];
            record[0] = view_id as u8;
            record[1] = match status {
                "included" => 0,
                "excluded" => 1,
                "ambiguous" => 2,
                _ => return Err(CoverageIndexError::InvalidRecord("source-scope status")),
            };
            put_u32(&mut record, 4, strings.intern(file));
            put_u32(&mut record, 8, strings.intern(reason));
            put_u32(
                &mut record,
                12,
                package_root.map_or(NO_STRING, |value| strings.intern(value)),
            );
            let (count, mask) = limitations.get(file).copied().unwrap_or_default();
            put_u64(&mut record, 16, usize_u64(count));
            put_u32(&mut record, 24, mask);
            Ok(record)
        })
        .collect()
}

fn optional_string_id(value: Option<&str>, strings: &mut StringTable) -> u32 {
    value.map_or(NO_STRING, |value| strings.intern(value))
}

fn confidence_record(
    confidence: &crate::coverage_report::CoverageConfidence,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> Result<[u8; CONFIDENCE_RECORD_SIZE], CoverageIndexError> {
    let mut record = [0_u8; CONFIDENCE_RECORD_SIZE];
    record[0] = match confidence.level.as_str() {
        "unexecuted" => 0,
        "executed" => 1,
        "action" => 2,
        _ => return Err(CoverageIndexError::InvalidRecord("confidence level")),
    };
    // Bit 2 and the second relation (24..40) held an assertion map's
    // credit; reserved.
    record[1] = u8::from(confidence.setup_only)
        | (u8::from(confidence.background_only) << 1)
        | (u8::from(confidence.e2e) << 3);
    let (offset, count) = relations.push_ids(&confidence.tests, strings);
    put_u64(&mut record, 8, offset);
    put_u64(&mut record, 16, count);
    for (index, values) in [&confidence.runners, &confidence.kinds]
        .into_iter()
        .enumerate()
    {
        let (offset, count) = relations.push(values, strings);
        put_u64(&mut record, 40 + index * 16, offset);
        put_u64(&mut record, 48 + index * 16, count);
    }
    Ok(record)
}

fn line_record(
    view_id: CoverageViewId,
    line: &crate::coverage_report::LineResult,
    confidence_index: usize,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; LINE_RECORD_SIZE] {
    let mut record = [0_u8; LINE_RECORD_SIZE];
    record[0] = view_id as u8;
    record[1] = u8::from(line.covered);
    // Inverted: a line every frontend declined is the exception, and a zeroed
    // byte then still reads as measured.
    record[2] = u8::from(!line.measured);
    put_u32(&mut record, 4, strings.intern(&line.file));
    put_u64(&mut record, 8, usize_u64(line.line));
    let (tests_offset, tests_count) = relations.push_ids(&line.tests, strings);
    put_u64(&mut record, 16, tests_offset);
    put_u64(&mut record, 24, tests_count);
    let (phases_offset, phases_count) = relations.push_ids(&line.phases, strings);
    put_u64(&mut record, 32, phases_offset);
    put_u64(&mut record, 40, phases_count);
    put_u64(&mut record, 48, usize_u64(confidence_index));
    record
}

fn test_summary_record(
    view_id: CoverageViewId,
    test: &crate::coverage_report::TestCoverageResult,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> Result<[u8; TEST_SUMMARY_RECORD_SIZE], CoverageIndexError> {
    let mut record = [0_u8; TEST_SUMMARY_RECORD_SIZE];
    record[0] = view_id as u8;
    record[1] = match test.role.as_str() {
        "test" => 0,
        "setup" => 1,
        "background" => 2,
        _ => return Err(CoverageIndexError::InvalidRecord("test role")),
    };
    // Byte 3 was reserved from the start and the reader refuses a record that
    // sets it, which is what makes this an addition rather than a format
    // change: the record is the same 64 bytes it always was.
    record[3] = match test.attribution.as_str() {
        crate::coverage_report::ATTRIBUTION_EXACT => 0,
        crate::coverage_report::ATTRIBUTION_RUN_WIDE => 1,
        crate::coverage_report::ATTRIBUTION_PARTIAL => 2,
        crate::coverage_report::ATTRIBUTION_BY_TIME => 3,
        _ => return Err(CoverageIndexError::InvalidRecord("test attribution")),
    };
    record[2] = match test.outcome.as_str() {
        "passed" => 0,
        "failed" => 1,
        "flaky" => 2,
        "skipped" => 3,
        "timedOut" => 4,
        "interrupted" => 5,
        "unknown" => 6,
        "unstarted" => 7,
        "todo" => 8,
        _ => return Err(CoverageIndexError::InvalidRecord("test outcome")),
    };
    put_u32(&mut record, 4, strings.intern(&test.id));
    put_u32(&mut record, 8, strings.intern(&test.name));
    put_u32(
        &mut record,
        12,
        optional_string_id(test.file.as_deref(), strings),
    );
    put_u32(
        &mut record,
        16,
        optional_string_id(test.title.as_deref(), strings),
    );
    put_u32(&mut record, 20, strings.intern(&test.provenance.runner));
    put_u32(&mut record, 24, strings.intern(&test.provenance.kind));
    put_u32(
        &mut record,
        28,
        optional_string_id(test.provenance.project.as_deref(), strings),
    );
    put_u32(&mut record, 32, strings.intern(&test.provenance.source));
    // The test's tags, as a run of strings: bytes 40..52 were reserved.
    let (tags_offset, tags_count) = relations.push(&test.provenance.tags, strings);
    put_u64(&mut record, 40, tags_offset);
    put_u32(&mut record, 48, u64_u32(tags_count));
    Ok(record)
}

fn phase_summary_record(
    view_id: CoverageViewId,
    phase: &PhaseRow<'_>,
    strings: &mut StringTable,
) -> [u8; PHASE_SUMMARY_RECORD_SIZE] {
    let mut record = [0_u8; PHASE_SUMMARY_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, strings.intern(&phase.phase.id));
    put_u32(&mut record, 8, strings.intern(&phase.phase.kind));
    put_u32(&mut record, 12, strings.intern(&phase.phase.operation));
    put_u32(
        &mut record,
        16,
        optional_string_id(phase.phase.source.as_deref(), strings),
    );
    put_u32(&mut record, 20, strings.intern(&phase.test));
    put_u32(
        &mut record,
        24,
        optional_string_id(phase.phase.status.as_deref(), strings),
    );
    put_u32(
        &mut record,
        28,
        optional_string_id(phase.phase.caused_by_phase_id.as_deref(), strings),
    );
    put_u64(&mut record, 32, usize_u64(phase.lines));
    put_u64(&mut record, 40, usize_u64(phase.vectors));
    record
}

struct AnchorInput<'a> {
    view_id: CoverageViewId,
    kind: u8,
    id: &'a str,
    file: &'a str,
    line: usize,
    column: usize,
    covered: bool,
    conditions: Option<(usize, usize)>,
    tests: &'a IdList,
}

fn anchor_record(
    input: AnchorInput<'_>,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; ANCHOR_RECORD_SIZE] {
    let mut record = [0_u8; ANCHOR_RECORD_SIZE];
    record[0] = input.view_id as u8;
    record[1] = input.kind;
    record[2] = u8::from(input.covered);
    put_u32(&mut record, 4, strings.intern(input.id));
    put_u32(&mut record, 8, strings.intern(input.file));
    put_u64(&mut record, 16, usize_u64(input.line));
    put_u64(&mut record, 24, usize_u64(input.column));
    if let Some((covered, total)) = input.conditions {
        put_u64(&mut record, 32, usize_u64(total));
        put_u64(&mut record, 40, usize_u64(covered));
    }
    let (tests_offset, tests_count) = relations.push_ids(input.tests, strings);
    put_u64(&mut record, 48, tests_offset);
    put_u64(&mut record, 56, tests_count);
    record
}

fn test_retry_record(
    view_id: CoverageViewId,
    test_string: u32,
    retry: usize,
) -> [u8; TEST_RETRY_RECORD_SIZE] {
    let mut record = [0_u8; TEST_RETRY_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, test_string);
    put_u64(&mut record, 8, usize_u64(retry));
    record
}

fn test_attempt_record(
    view_id: CoverageViewId,
    test_string: u32,
    attempt: &crate::coverage_report::TestAttempt,
    strings: &mut StringTable,
) -> [u8; TEST_ATTEMPT_RECORD_SIZE] {
    let mut record = [0_u8; TEST_ATTEMPT_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, test_string);
    put_u64(&mut record, 8, usize_u64(attempt.retry));
    put_u32(&mut record, 16, strings.intern(&attempt.status));
    put_u32(
        &mut record,
        20,
        optional_string_id(attempt.expected_status.as_deref(), strings),
    );
    record
}

fn test_line_record(
    view_id: CoverageViewId,
    test_string: u32,
    line: &crate::coverage_report::SourceLine,
    strings: &mut StringTable,
) -> [u8; TEST_LINE_RECORD_SIZE] {
    let mut record = [0_u8; TEST_LINE_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, test_string);
    put_u32(&mut record, 8, strings.intern_shared(&line.file));
    put_u64(&mut record, 16, usize_u64(line.line));
    record
}

fn test_hit_record(
    view_id: CoverageViewId,
    test_string: u32,
    hit: &Id,
    strings: &mut StringTable,
) -> [u8; TEST_HIT_RECORD_SIZE] {
    let mut record = [0_u8; TEST_HIT_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, test_string);
    put_u32(&mut record, 8, strings.intern_shared(hit));
    record
}

fn test_vector_record(vector: &McdcVector, values: &mut Vec<u8>) -> [u8; TEST_VECTOR_RECORD_SIZE] {
    let mut record = [0_u8; TEST_VECTOR_RECORD_SIZE];
    record[0] = u8::from(vector.outcome);
    put_u64(&mut record, 8, usize_u64(values.len()));
    put_u64(&mut record, 16, usize_u64(vector.values.len()));
    values.extend(vector.values.iter().map(|value| match value {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }));
    record
}

fn test_decision_record(
    view_id: CoverageViewId,
    test_string: u32,
    decision_id: &str,
    vectors_offset: usize,
    vectors_count: usize,
    strings: &mut StringTable,
) -> [u8; TEST_DECISION_RECORD_SIZE] {
    let mut record = [0_u8; TEST_DECISION_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, test_string);
    put_u32(&mut record, 8, strings.intern(decision_id));
    put_u64(&mut record, 16, usize_u64(vectors_offset));
    put_u64(&mut record, 24, usize_u64(vectors_count));
    record
}

struct HitMetadataInput<'a> {
    view_id: CoverageViewId,
    kind: u8,
    id: &'a str,
    file: &'a str,
    line: usize,
    column: usize,
    branch_kind: Option<&'a str>,
    label: Option<&'a str>,
    alternative: Option<&'a str>,
    source: &'a str,
    tests: &'a IdList,
}

fn hit_metadata_record(
    input: HitMetadataInput<'_>,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; HIT_METADATA_RECORD_SIZE] {
    let mut record = [0_u8; HIT_METADATA_RECORD_SIZE];
    record[0] = input.view_id as u8;
    record[1] = input.kind;
    put_u32(&mut record, 4, strings.intern(input.id));
    put_u32(&mut record, 8, strings.intern(input.file));
    put_u64(&mut record, 16, usize_u64(input.line));
    put_u64(&mut record, 24, usize_u64(input.column));
    put_u32(
        &mut record,
        32,
        optional_string_id(input.branch_kind, strings),
    );
    put_u32(&mut record, 36, optional_string_id(input.label, strings));
    put_u32(
        &mut record,
        40,
        optional_string_id(input.alternative, strings),
    );
    put_u32(&mut record, 44, strings.intern(input.source));
    let (tests_offset, tests_count) = relations.push_ids(input.tests, strings);
    put_u64(&mut record, 48, tests_offset);
    put_u64(&mut record, 56, tests_count);
    record
}

/// A limitation as the index stores it: every field written out.
struct Limitation<'a> {
    id: &'a str,
    kind: &'a str,
    file: &'a str,
    source: &'a str,
    reason: &'a str,
    line: u64,
    column: u64,
}

impl<'a> Limitation<'a> {
    fn read(limitation: &'a serde_json::Value) -> Result<Self, CoverageIndexError> {
        let field = |name| {
            limitation
                .get(name)
                .and_then(serde_json::Value::as_str)
                .ok_or(CoverageIndexError::InvalidRecord("coverage limitation"))
        };
        let number = |name| {
            limitation
                .get(name)
                .and_then(serde_json::Value::as_u64)
                .ok_or(CoverageIndexError::InvalidRecord("coverage limitation"))
        };
        Ok(Self {
            id: field("id")?,
            kind: field("kind")?,
            file: field("file")?,
            source: field("source")?,
            reason: field("reason")?,
            line: number("line")?,
            column: number("column")?,
        })
    }
}

fn limitation_record(
    view_id: CoverageViewId,
    limitation: &serde_json::Value,
    strings: &mut StringTable,
) -> [u8; LIMITATION_RECORD_SIZE] {
    let read = Limitation::read(limitation).expect(CHECKED);
    let mut record = [0_u8; LIMITATION_RECORD_SIZE];
    record[0] = view_id as u8;
    record[1] = u8::from(crate::coverage_report::blocking_limitation(limitation));
    put_u32(&mut record, 4, strings.intern(read.id));
    put_u32(&mut record, 8, strings.intern(read.kind));
    put_u32(&mut record, 12, strings.intern(read.file));
    put_u32(&mut record, 16, strings.intern(read.source));
    put_u32(&mut record, 20, strings.intern(read.reason));
    put_u64(&mut record, 24, read.line);
    put_u64(&mut record, 32, read.column);
    record
}

fn decision_metadata_record(
    view_id: CoverageViewId,
    decision: &crate::coverage_report::DecisionResult,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; DECISION_METADATA_RECORD_SIZE] {
    let mut record = [0_u8; DECISION_METADATA_RECORD_SIZE];
    record[0] = view_id as u8;
    put_u32(&mut record, 4, strings.intern(&decision.meta.id));
    put_u32(&mut record, 8, strings.intern(&decision.meta.file));
    put_u32(&mut record, 12, strings.intern(&decision.meta.source));
    put_u32(&mut record, 16, strings.intern(&decision.meta.kind));
    put_u64(&mut record, 24, usize_u64(decision.meta.line));
    put_u64(&mut record, 32, usize_u64(decision.meta.column));
    let (conditions_offset, conditions_count) =
        relations.push(decision.meta.conditions.clone(), strings);
    put_u64(&mut record, 40, conditions_offset);
    put_u64(&mut record, 48, conditions_count);
    record
}

fn decision_vector_observation_record(
    observation: &crate::coverage_report::VectorObservation,
    confidence_index: usize,
    vector_index: usize,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; DECISION_VECTOR_OBSERVATION_RECORD_SIZE] {
    let mut record = [0_u8; DECISION_VECTOR_OBSERVATION_RECORD_SIZE];
    put_u64(&mut record, 0, usize_u64(confidence_index));
    put_u64(&mut record, 8, usize_u64(vector_index));
    for (offset, values) in [
        (16, &observation.tests),
        (32, &observation.phases),
        (48, &observation.explicit_phases),
    ] {
        let (relation_offset, relation_count) = relations.push_ids(values, strings);
        put_u64(&mut record, offset, relation_offset);
        put_u64(&mut record, offset + 8, relation_count);
    }
    record
}

fn decision_condition_record(
    condition: &crate::coverage_report::ConditionResult,
    witness_vectors: Option<(usize, usize)>,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; DECISION_CONDITION_RECORD_SIZE] {
    let mut record = [0_u8; DECISION_CONDITION_RECORD_SIZE];
    // Bit 1 held an assertion map's credit; reserved.
    record[0] = u8::from(condition.covered) | (u8::from(condition.witness.is_some()) << 2);
    put_u32(&mut record, 4, strings.intern(&condition.source));
    put_u64(&mut record, 8, usize_u64(condition.index));
    if let Some((first, second)) = witness_vectors {
        put_u64(&mut record, 16, usize_u64(first));
        put_u64(&mut record, 24, usize_u64(second));
    }
    let empty = Default::default();
    let witness_tests = condition.witness_tests.as_ref().unwrap_or(&empty);
    for (offset, values) in [(32, &witness_tests[0]), (48, &witness_tests[1])] {
        let (relation_offset, relation_count) = relations.push_ids(values, strings);
        put_u64(&mut record, offset, relation_offset);
        put_u64(&mut record, offset + 8, relation_count);
    }
    record
}

struct DecisionDetailInput<'a> {
    view_id: CoverageViewId,
    decision: &'a crate::coverage_report::DecisionResult,
    confidence_index: usize,
    observations: (usize, usize),
    conditions: (usize, usize),
}

fn decision_detail_record(
    input: DecisionDetailInput<'_>,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; DECISION_DETAIL_RECORD_SIZE] {
    let mut record = [0_u8; DECISION_DETAIL_RECORD_SIZE];
    record[0] = input.view_id as u8;
    record[1] = u8::from(input.decision.executed) | (u8::from(input.decision.covered) << 1);
    put_u32(&mut record, 4, strings.intern(&input.decision.meta.id));
    put_u64(&mut record, 8, usize_u64(input.confidence_index));
    let (tests_offset, tests_count) = relations.push_ids(&input.decision.tests, strings);
    put_u64(&mut record, 16, tests_offset);
    put_u64(&mut record, 24, tests_count);
    put_u64(&mut record, 32, usize_u64(input.observations.0));
    put_u64(&mut record, 40, usize_u64(input.observations.1));
    put_u64(&mut record, 48, usize_u64(input.conditions.0));
    put_u64(&mut record, 56, usize_u64(input.conditions.1));
    record
}

fn coverage_model_record(
    variant: &str,
    model: &CoverageModel,
    strings: &mut StringTable,
    relations: &mut StringRelations,
) -> [u8; COVERAGE_MODEL_RECORD_SIZE] {
    let mut record = [0_u8; COVERAGE_MODEL_RECORD_SIZE];
    put_u32(&mut record, 0, strings.intern(variant));
    put_u32(&mut record, 4, strings.intern(&model.name));
    put_u32(&mut record, 8, strings.intern(&model.completeness_meaning));
    let (measured_offset, measured_count) = relations.push(model.measured.clone(), strings);
    put_u64(&mut record, 16, measured_offset);
    put_u64(&mut record, 24, measured_count);
    let (not_measured_offset, not_measured_count) =
        relations.push(model.not_measured.clone(), strings);
    put_u64(&mut record, 32, not_measured_offset);
    put_u64(&mut record, 40, not_measured_count);
    record
}

pub fn coverage_index_sections(
    report: &CoverageReport,
) -> Result<Vec<QueryIndexSection>, CoverageIndexError> {
    let mut sections = sections_from(
        [
            (CoverageViewId::All, &report.view),
            (CoverageViewId::Passed, &report.filters.passed),
            (CoverageViewId::Failed, &report.filters.failed),
        ]
        .map(Ok::<_, CoverageIndexError>),
        report.passed_is_whole,
        Some(&report.view),
        |view| (view, &[]),
        |_| {},
    )?;
    sections.extend(mutation_sections(report.mutation.as_ref())?);
    Ok(sections)
}

/// The index of a run's views, given one at a time: a view built for the
/// index is freed once its records are written, so the three are never held
/// at once. The first view must be [`CoverageViewId::All`].
pub fn coverage_index_sections_from<V, E>(
    views: impl IntoIterator<Item = Result<(CoverageViewId, V), E>>,
) -> Result<Vec<QueryIndexSection>, E>
where
    V: std::borrow::Borrow<crate::coverage_report::CoverageView>,
    E: From<CoverageIndexError>,
{
    coverage_index_sections_with_whole_passed(views, false)
}

/// [`coverage_index_sections_from`], told whether the passed view is the
/// whole view (`passing_is_every_result`), which it then need not be given:
/// its records are the whole view's with the passed view's id, written right
/// after the whole view's,
/// copied where they were built again -- on a large all-passing run the most
/// of a second whole index, alone after the analysis. Each copied record
/// points into the shared confidence, vector and condition records at the
/// whole view's entries, which are the same; its strings and string runs
/// are interned once already.
pub fn coverage_index_sections_with_whole_passed<V, E>(
    views: impl IntoIterator<Item = Result<(CoverageViewId, V), E>>,
    passed_is_whole: bool,
) -> Result<Vec<QueryIndexSection>, E>
where
    V: std::borrow::Borrow<crate::coverage_report::CoverageView>,
    E: From<CoverageIndexError>,
{
    sections_from(
        views,
        passed_is_whole,
        None,
        |view| (view.borrow(), &[]),
        drop,
    )
}

/// Where the whole view's own records lie in each section, as (start, end)
/// byte ranges: its lines, its phases, its decisions' details and metadata
/// with the anchors and hits of every obligation, and each test's records.
#[derive(Default)]
struct WholeBlocks {
    lines: (usize, usize),
    phases: (usize, usize),
    obligations: [(usize, usize); 4],
    tests: HashMap<String, [(usize, usize); 6]>,
}

/// Whether `passed` has every obligation, line and phase of the whole view
/// as it is, and each of its tests as the whole view has it: what a skipped
/// test that recorded nothing leaves out of a passed view and nothing else.
/// Those records are then the whole view's, under the passed view's id.
fn copies_whole(
    whole: &crate::coverage_report::CoverageView,
    passed: &crate::coverage_report::CoverageView,
) -> bool {
    let tests = whole
        .tests
        .iter()
        .map(|test| (test.id.as_str(), test))
        .collect::<HashMap<_, _>>();
    passed.lines == whole.lines
        && passed.decisions == whole.decisions
        && passed.branches == whole.branches
        && passed.points == whole.points
        && passed.phases == whole.phases
        && passed
            .tests
            .iter()
            .all(|test| tests.get(test.id.as_str()) == Some(&test))
}

/// The records in `range` of `records` again at its end, as the passed
/// view's: every per-view record starts with its view's id.
fn copy_as_passed(records: &mut Vec<u8>, (start, end): (usize, usize), size: usize) {
    let at = records.len();
    records.extend_from_within(start..end);
    records[at..]
        .chunks_exact_mut(size)
        .for_each(|record| record[0] = CoverageViewId::Passed as u8);
}

/// Byte 1 of a whole-view record of a test's lines, hits or decisions when
/// they are the passed view's records of that test too: a test that passed
/// has the same in both views, and its records were written twice, most of a
/// large run's index.
const ALSO_PASSED: u8 = 1;

/// The whole view's records in `range` taken as the passed view's too.
fn mark_also_passed(records: &mut [u8], (start, end): (usize, usize), size: usize) {
    records[start..end]
        .chunks_exact_mut(size)
        .for_each(|record| record[1] = ALSO_PASSED);
}

/// Whether the test decision records from `at` to the end are those in
/// `range`, record for record, but for their view and where their vectors
/// lie, and each one's vectors are the same.
fn same_decisions(
    decisions: &[u8],
    (start, end): (usize, usize),
    at: usize,
    vectors: &[u8],
    values: &[u8],
) -> bool {
    let vectors_of = |record: &[u8]| {
        let offset = get_usize(record, 16) * TEST_VECTOR_RECORD_SIZE;
        &vectors[offset..offset + get_usize(record, 24) * TEST_VECTOR_RECORD_SIZE]
    };
    let same_vector = |whole: &[u8], passed: &[u8]| {
        let values_of = |vector: &[u8]| {
            let offset = get_usize(vector, 8);
            &values[offset..offset + get_usize(vector, 16)]
        };
        whole[..8] == passed[..8] && values_of(whole) == values_of(passed)
    };
    decisions.len() - at == end - start
        && decisions[start..end]
            .chunks_exact(TEST_DECISION_RECORD_SIZE)
            .zip(decisions[at..].chunks_exact(TEST_DECISION_RECORD_SIZE))
            .all(|(whole, passed)| {
                whole[1..16] == passed[1..16]
                    && whole[24..] == passed[24..]
                    && vectors_of(whole)
                        .chunks_exact(TEST_VECTOR_RECORD_SIZE)
                        .zip(vectors_of(passed).chunks_exact(TEST_VECTOR_RECORD_SIZE))
                        .all(|(whole, passed)| same_vector(whole, passed))
            })
}

/// Whether the records from `at` to the end are those in `range`, record for
/// record, but for their view.
fn same_records(records: &[u8], (start, end): (usize, usize), at: usize, size: usize) -> bool {
    records.len() - at == end - start
        && records[start..end]
            .chunks_exact(size)
            .zip(records[at..].chunks_exact(size))
            .all(|(whole, passed)| whole[1..] == passed[1..])
}

pub(crate) fn sections_for_views<'r, E: From<CoverageIndexError>>(
    views: impl IntoIterator<Item = Result<(CoverageViewId, crate::coverage_report::IndexView<'r>), E>>,
    passed_is_whole: bool,
) -> Result<Vec<QueryIndexSection>, E> {
    sections_from(
        views,
        passed_is_whole,
        None,
        |built| (&built.view, &built.phases),
        // Its lists and names are many, and nobody waits for them.
        |built| crate::threads::background(move || drop(built.view)),
    )
}

fn sections_from<'r, V, E>(
    views: impl IntoIterator<Item = Result<(CoverageViewId, V), E>>,
    passed_is_whole: bool,
    whole_view: Option<&CoverageView>,
    parts: impl Fn(&V) -> (&CoverageView, &[PhaseRow<'r>]),
    let_go: impl Fn(V),
) -> Result<Vec<QueryIndexSection>, E>
where
    E: From<CoverageIndexError>,
{
    // A test fault stands in for a run past the format's limits, which no
    // test can hold in memory, so each place that builds an index meets one
    // it cannot build.
    if crate::fault::injected("coverage-index-build") {
        return Err(CoverageIndexError::SizeOverflow.into());
    }
    let mut model_of_all = None;
    let mut strings = StringTable::default();
    let mut relations = StringRelations::default();
    let mut summaries = Vec::with_capacity(3 * SUMMARY_RECORD_SIZE);
    let mut gaps = Vec::new();
    let mut decision_gaps = Vec::new();
    let mut dimensions = Vec::new();
    let mut projection_records = Vec::new();
    let mut scope_entries = Vec::new();
    let mut confidence_records = Vec::new();
    let mut line_records = Vec::new();
    let mut test_summaries = Vec::new();
    let mut phase_summaries = Vec::new();
    let mut anchors = Vec::new();
    let mut test_retries = Vec::new();
    let mut test_attempts = Vec::new();
    let mut test_lines = Vec::new();
    let mut test_hits = Vec::new();
    let mut test_decisions = Vec::new();
    let mut test_vectors = Vec::new();
    let mut vector_values = Vec::new();
    let mut hit_metadata = Vec::new();
    let mut decision_metadata = Vec::new();
    let mut decision_details = Vec::new();
    let mut decision_vector_observations = Vec::new();
    let mut decision_conditions = Vec::new();
    let mut limitations = Vec::new();
    // Every section whose records are a view's own, each record starting
    // with its view's id, and the size of its records.
    macro_rules! per_view {
        ($apply:ident $(, $ranges:ident)?) => {
            $apply!(
                $($ranges;)?
                summaries: SUMMARY_RECORD_SIZE,
                gaps: FILE_GAP_RECORD_SIZE,
                decision_gaps: DECISION_GAP_RECORD_SIZE,
                dimensions: DIMENSION_RECORD_SIZE,
                projection_records: PROJECTION_RECORD_SIZE,
                scope_entries: SCOPE_ENTRY_RECORD_SIZE,
                line_records: LINE_RECORD_SIZE,
                test_summaries: TEST_SUMMARY_RECORD_SIZE,
                phase_summaries: PHASE_SUMMARY_RECORD_SIZE,
                anchors: ANCHOR_RECORD_SIZE,
                test_retries: TEST_RETRY_RECORD_SIZE,
                test_attempts: TEST_ATTEMPT_RECORD_SIZE,
                hit_metadata: HIT_METADATA_RECORD_SIZE,
                decision_metadata: DECISION_METADATA_RECORD_SIZE,
                decision_details: DECISION_DETAIL_RECORD_SIZE,
                limitations: LIMITATION_RECORD_SIZE,
            )
        };
    }
    macro_rules! lengths {
        ($($records:ident: $size:expr),* $(,)?) => {
            [$($records.len()),*]
        };
    }
    macro_rules! copy_whole_as_passed {
        ($whole:ident; $($records:ident: $size:expr),* $(,)?) => {{
            let mut ranges = $whole.iter();
            $(
                let (start, end) = *ranges.next().expect("a range per section");
                let mut copied = $records[start..end].to_vec();
                copied
                    .chunks_exact_mut($size)
                    .for_each(|record| record[0] = CoverageViewId::Passed as u8);
                $records.extend_from_slice(&copied);
            )*
        }};
    }
    // Where the whole view's own records lie, when the whole view is at hand:
    // a passed view that differs from it only by tests that recorded nothing
    // (skipped ones, most often) has those records copied rather than built
    // again (`copies_whole`).
    let mut blocks: Option<WholeBlocks> = None;
    // Where each test's lines and hits lie among the whole view's records,
    // for the passed view's records of the test to be found alike.
    let mut whole_tests = HashMap::<String, [(usize, usize); 3]>::new();
    let no_tests = IdList::default();
    for item in views {
        let (id, owned) = item?;
        // Written with the whole view's, below.
        if id == CoverageViewId::Passed && passed_is_whole {
            continue;
        }
        let starts = (id == CoverageViewId::All).then_some(per_view!(lengths));
        let test_starts = (id == CoverageViewId::All).then_some([
            test_lines.len(),
            test_hits.len(),
            test_decisions.len(),
        ]);
        let (view, rows) = parts(&owned);
        let copied = blocks.as_ref().filter(|_| {
            id == CoverageViewId::Passed
                && whole_view.is_some_and(|whole| copies_whole(whole, view))
        });
        let mut recorded = WholeBlocks::default();
        check_view(view)?;
        let scope = scope_projection(view.scope.as_ref(), &view.model.language, &view.model.name)?;
        if id == CoverageViewId::All {
            model_of_all = Some((view.variant.clone(), view.model.clone()));
        }
        summaries.extend_from_slice(&summary_record(id, view, &mut strings));
        // What the tests cover of each file, all kinds together: a directory
        // read e2e 18.18%, every other kind 0.00% and 100.00% in all, and
        // nothing said that the rest ran while no test was running. Filed
        // under the name the tests' own dimension has, which no kind can be.
        let tested = crate::coverage_report::entries_in_kind_rows(view)
            .into_iter()
            .collect::<Selected>();
        let selections = projections(view);
        let mut projected = projected_all(
            view,
            selections
                .iter()
                .map(|(_, _, selected)| (selected, true))
                .chain((!tested.is_empty()).then_some((&tested, false))),
        )
        .into_iter();
        let whole = projected.next().expect("the whole view is projected");
        projection_records.extend_from_slice(&projection_record(
            rows,
            (id, view, &scope),
            (None, &whole),
            None,
            None,
            &mut strings,
            &mut relations,
        ));
        for entry in scope_entry_records(id, view, &mut strings)? {
            scope_entries.extend_from_slice(&entry);
        }
        for limitation in &view.limitations {
            limitations.extend_from_slice(&limitation_record(id, limitation, &mut strings));
        }
        let at = line_records.len();
        if let Some(copied) = copied {
            copy_as_passed(&mut line_records, copied.lines, LINE_RECORD_SIZE);
        } else {
            for line in &view.lines {
                let confidence_index = confidence_records.len() / CONFIDENCE_RECORD_SIZE;
                confidence_records.extend_from_slice(&confidence_record(
                    &line.confidence,
                    &mut strings,
                    &mut relations,
                )?);
                line_records.extend_from_slice(&line_record(
                    id,
                    line,
                    confidence_index,
                    &mut strings,
                    &mut relations,
                ));
            }
        }
        recorded.lines = (at, line_records.len());
        if let Some(copied) = copied {
            for test in &view.tests {
                let ranges = &copied.tests[test.id.as_str()];
                copy_as_passed(&mut test_summaries, ranges[0], TEST_SUMMARY_RECORD_SIZE);
                copy_as_passed(&mut test_retries, ranges[1], TEST_RETRY_RECORD_SIZE);
                copy_as_passed(&mut test_attempts, ranges[2], TEST_ATTEMPT_RECORD_SIZE);
                mark_also_passed(&mut test_lines, ranges[3], TEST_LINE_RECORD_SIZE);
                mark_also_passed(&mut test_hits, ranges[4], TEST_HIT_RECORD_SIZE);
                mark_also_passed(&mut test_decisions, ranges[5], TEST_DECISION_RECORD_SIZE);
            }
        } else {
            for test in &view.tests {
                let at = [
                    test_summaries.len(),
                    test_retries.len(),
                    test_attempts.len(),
                    test_lines.len(),
                    test_hits.len(),
                    test_decisions.len(),
                ];
                test_summaries.extend_from_slice(&test_summary_record(
                    id,
                    test,
                    &mut strings,
                    &mut relations,
                )?);
                // Interned by its summary: each record of the test names it by
                // that number rather than hashing the long id again.
                let test_string = strings.intern(&test.id);
                for retry in &test.retries {
                    test_retries.extend_from_slice(&test_retry_record(id, test_string, *retry));
                }
                for attempt in &test.attempts {
                    test_attempts.extend_from_slice(&test_attempt_record(
                        id,
                        test_string,
                        attempt,
                        &mut strings,
                    ));
                }
                for line in &test.lines {
                    test_lines.extend_from_slice(&test_line_record(
                        id,
                        test_string,
                        line,
                        &mut strings,
                    ));
                }
                for hit in &test.hits {
                    test_hits.extend_from_slice(&test_hit_record(
                        id,
                        test_string,
                        hit,
                        &mut strings,
                    ));
                }
                let at_vectors = [test_vectors.len(), vector_values.len()];
                for decision in &test.decisions {
                    let vectors_offset = test_vectors.len() / TEST_VECTOR_RECORD_SIZE;
                    for vector in &decision.vectors {
                        test_vectors
                            .extend_from_slice(&test_vector_record(vector, &mut vector_values));
                    }
                    test_decisions.extend_from_slice(&test_decision_record(
                        id,
                        test_string,
                        &decision.id,
                        vectors_offset,
                        decision.vectors.len(),
                        &mut strings,
                    ));
                }
                // A passed test's lines, hits and decisions, as the whole
                // view holds them, are the whole view's records, marked as
                // the passed view's too, not written again.
                let lines = (at[3], test_lines.len());
                let hits = (at[4], test_hits.len());
                let decisions = (at[5], test_decisions.len());
                if id == CoverageViewId::All {
                    whole_tests.insert(test.id.clone(), [lines, hits, decisions]);
                } else if id == CoverageViewId::Passed
                    && let Some(&[whole_lines, whole_hits, whole_decisions]) =
                        whole_tests.get(test.id.as_str())
                    && same_records(&test_lines, whole_lines, at[3], TEST_LINE_RECORD_SIZE)
                    && same_records(&test_hits, whole_hits, at[4], TEST_HIT_RECORD_SIZE)
                    && same_decisions(
                        &test_decisions,
                        whole_decisions,
                        at[5],
                        &test_vectors,
                        &vector_values,
                    )
                {
                    test_lines.truncate(at[3]);
                    test_hits.truncate(at[4]);
                    test_decisions.truncate(at[5]);
                    test_vectors.truncate(at_vectors[0]);
                    vector_values.truncate(at_vectors[1]);
                    mark_also_passed(&mut test_lines, whole_lines, TEST_LINE_RECORD_SIZE);
                    mark_also_passed(&mut test_hits, whole_hits, TEST_HIT_RECORD_SIZE);
                    mark_also_passed(
                        &mut test_decisions,
                        whole_decisions,
                        TEST_DECISION_RECORD_SIZE,
                    );
                }
                if whole_view.is_some() {
                    let end = [
                        test_summaries.len(),
                        test_retries.len(),
                        test_attempts.len(),
                        test_lines.len(),
                        test_hits.len(),
                        test_decisions.len(),
                    ];
                    recorded.tests.insert(
                        test.id.clone(),
                        std::array::from_fn(|at_| (at[at_], end[at_])),
                    );
                }
            }
        }
        let at = phase_summaries.len();
        if let Some(copied) = copied {
            copy_as_passed(
                &mut phase_summaries,
                copied.phases,
                PHASE_SUMMARY_RECORD_SIZE,
            );
        } else {
            for phase in phase_rows(view, rows) {
                phase_summaries.extend_from_slice(&phase_summary_record(id, &phase, &mut strings));
            }
        }
        recorded.phases = (at, phase_summaries.len());
        let at = [
            decision_details.len(),
            decision_metadata.len(),
            anchors.len(),
            hit_metadata.len(),
        ];
        if let Some(copied) = copied {
            copy_as_passed(
                &mut decision_details,
                copied.obligations[0],
                DECISION_DETAIL_RECORD_SIZE,
            );
            copy_as_passed(
                &mut decision_metadata,
                copied.obligations[1],
                DECISION_METADATA_RECORD_SIZE,
            );
            copy_as_passed(&mut anchors, copied.obligations[2], ANCHOR_RECORD_SIZE);
            copy_as_passed(
                &mut hit_metadata,
                copied.obligations[3],
                HIT_METADATA_RECORD_SIZE,
            );
        } else {
            for decision in &view.decisions {
                let confidence_index = confidence_records.len() / CONFIDENCE_RECORD_SIZE;
                confidence_records.extend_from_slice(&confidence_record(
                    &decision.confidence,
                    &mut strings,
                    &mut relations,
                )?);
                let observations_offset =
                    decision_vector_observations.len() / DECISION_VECTOR_OBSERVATION_RECORD_SIZE;
                for observation in &decision.vector_observations {
                    let observation_confidence = confidence_records.len() / CONFIDENCE_RECORD_SIZE;
                    confidence_records.extend_from_slice(&confidence_record(
                        &observation.confidence,
                        &mut strings,
                        &mut relations,
                    )?);
                    let vector_index = test_vectors.len() / TEST_VECTOR_RECORD_SIZE;
                    test_vectors.extend_from_slice(&test_vector_record(
                        &observation.vector,
                        &mut vector_values,
                    ));
                    decision_vector_observations.extend_from_slice(
                        &decision_vector_observation_record(
                            observation,
                            observation_confidence,
                            vector_index,
                            &mut strings,
                            &mut relations,
                        ),
                    );
                }
                let conditions_offset = decision_conditions.len() / DECISION_CONDITION_RECORD_SIZE;
                // A decision has conditions.
                decision.conditions.iter().for_each(|condition| {
                    let witness_vectors = if let Some(witness) = &condition.witness {
                        let first = test_vectors.len() / TEST_VECTOR_RECORD_SIZE;
                        test_vectors.extend_from_slice(&test_vector_record(
                            &witness[0],
                            &mut vector_values,
                        ));
                        let second = test_vectors.len() / TEST_VECTOR_RECORD_SIZE;
                        test_vectors.extend_from_slice(&test_vector_record(
                            &witness[1],
                            &mut vector_values,
                        ));
                        Some((first, second))
                    } else {
                        None
                    };
                    decision_conditions.extend_from_slice(&decision_condition_record(
                        condition,
                        witness_vectors,
                        &mut strings,
                        &mut relations,
                    ));
                });
                decision_details.extend_from_slice(&decision_detail_record(
                    DecisionDetailInput {
                        view_id: id,
                        decision,
                        confidence_index,
                        observations: (observations_offset, decision.vector_observations.len()),
                        conditions: (conditions_offset, decision.conditions.len()),
                    },
                    &mut strings,
                    &mut relations,
                ));
                decision_metadata.extend_from_slice(&decision_metadata_record(
                    id,
                    decision,
                    &mut strings,
                    &mut relations,
                ));
                anchors.extend_from_slice(&anchor_record(
                    AnchorInput {
                        view_id: id,
                        kind: 0,
                        id: &decision.meta.id,
                        file: &decision.meta.file,
                        line: decision.meta.line,
                        column: decision.meta.column,
                        covered: decision.covered,
                        conditions: Some((
                            decision
                                .conditions
                                .iter()
                                .filter(|condition| condition.covered)
                                .count(),
                            decision.conditions.len(),
                        )),
                        tests: &decision.tests,
                    },
                    &mut strings,
                    &mut relations,
                ));
            }
            for branch in &view.branches {
                anchors.extend_from_slice(&anchor_record(
                    AnchorInput {
                        view_id: id,
                        kind: 1,
                        id: &branch.meta.id,
                        file: &branch.meta.file,
                        line: branch.meta.line,
                        column: branch.meta.column,
                        covered: branch.covered,
                        conditions: None,
                        tests: &no_tests,
                    },
                    &mut strings,
                    &mut relations,
                ));
                for alternative in &branch.alternatives {
                    hit_metadata.extend_from_slice(&hit_metadata_record(
                        HitMetadataInput {
                            view_id: id,
                            kind: 2,
                            id: &alternative.id,
                            file: &branch.meta.file,
                            line: branch.meta.line,
                            column: branch.meta.column,
                            branch_kind: Some(&branch.meta.kind),
                            label: Some(&branch.meta.id),
                            alternative: Some(&alternative.label),
                            source: &branch.meta.source,
                            tests: &alternative.tests,
                        },
                        &mut strings,
                        &mut relations,
                    ));
                }
            }
            for point in &view.points {
                anchors.extend_from_slice(&anchor_record(
                    AnchorInput {
                        view_id: id,
                        kind: match point.meta.kind {
                            crate::coverage_analysis::PointKind::Statement => 2,
                            crate::coverage_analysis::PointKind::Function => 3,
                        },
                        id: &point.meta.id,
                        file: &point.meta.file,
                        line: point.meta.line,
                        column: point.meta.column,
                        covered: point.covered,
                        conditions: None,
                        tests: &point.tests,
                    },
                    &mut strings,
                    &mut relations,
                ));
                hit_metadata.extend_from_slice(&hit_metadata_record(
                    HitMetadataInput {
                        view_id: id,
                        kind: match point.meta.kind {
                            crate::coverage_analysis::PointKind::Statement => 0,
                            crate::coverage_analysis::PointKind::Function => 1,
                        },
                        id: &point.meta.id,
                        file: &point.meta.file,
                        line: point.meta.line,
                        column: point.meta.column,
                        branch_kind: None,
                        label: point.meta.label.as_deref(),
                        alternative: None,
                        source: &point.meta.source,
                        tests: &point.tests,
                    },
                    &mut strings,
                    &mut relations,
                ));
            }
        }
        let end = [
            decision_details.len(),
            decision_metadata.len(),
            anchors.len(),
            hit_metadata.len(),
        ];
        recorded.obligations = std::array::from_fn(|at_| (at[at_], end[at_]));
        let unnamed = || CoverageIndexError::InvalidRecord("dimension name");
        for value in &view.coverage_by_kind {
            let name = value.kind.as_deref().ok_or_else(unnamed)?;
            dimensions.extend_from_slice(&dimension_record(
                id,
                CoverageDimension::Kind,
                name,
                value,
                &mut strings,
            ));
        }
        for value in &view.coverage_by_runner {
            let name = value.runner.as_deref().ok_or_else(unnamed)?;
            dimensions.extend_from_slice(&dimension_record(
                id,
                CoverageDimension::Runner,
                name,
                value,
                &mut strings,
            ));
        }
        let role = |role: &str| view.tests.iter().filter(|test| test.role == role).count();
        dimensions.extend_from_slice(&dimension_record(
            id,
            CoverageDimension::Tests,
            "",
            &crate::coverage_report::DimensionCoverage {
                kind: None,
                runner: None,
                tests: role("test"),
                setups: role("setup"),
                attributed: view
                    .tests
                    .iter()
                    .filter(|test| {
                        test.role == "test"
                            && crate::coverage_report::coverage_is_its_own(&test.attribution)
                    })
                    .count(),
                summary: crate::coverage_report::summary_for_tests(view).expect(CHECKED),
            },
            &mut strings,
        ));
        for (decision, &missing) in view.decisions.iter().zip(&whole.missing) {
            decision_gaps.extend_from_slice(&decision_gap_record(
                id,
                decision,
                missing,
                None,
                None,
                &mut strings,
            ));
        }
        for (file, gap) in &whole.gaps {
            gaps.extend_from_slice(&file_gap_record(id, file, gap, None, None, &mut strings));
        }
        for (kind, runner, selected) in &selections {
            let projected = projected.next().expect("each selection is projected");
            projection_records.extend_from_slice(&projection_record(
                rows,
                (id, view, &scope),
                (Some(selected), &projected),
                kind.as_deref(),
                runner.as_deref(),
                &mut strings,
                &mut relations,
            ));
            for (decision, &missing) in view.decisions.iter().zip(&projected.missing) {
                decision_gaps.extend_from_slice(&decision_gap_record(
                    id,
                    decision,
                    missing,
                    kind.as_deref(),
                    runner.as_deref(),
                    &mut strings,
                ));
            }
            for (file, gap) in &projected.gaps {
                gaps.extend_from_slice(&file_gap_record(
                    id,
                    file,
                    gap,
                    kind.as_deref(),
                    runner.as_deref(),
                    &mut strings,
                ));
            }
        }
        if let Some(tested) = projected.next() {
            for (file, gap) in &tested.gaps {
                gaps.extend_from_slice(&file_gap_record(
                    id,
                    file,
                    gap,
                    Some(ALL_TESTS),
                    None,
                    &mut strings,
                ));
            }
        }
        if id == CoverageViewId::All && whole_view.is_some() {
            blocks = Some(recorded);
        }
        if let Some(starts) = starts
            && passed_is_whole
        {
            let whole = starts
                .into_iter()
                .zip(per_view!(lengths))
                .collect::<Vec<_>>();
            per_view!(copy_whole_as_passed, whole);
            let [lines, hits, decisions] = test_starts.expect("the whole view's starts are known");
            let lines = (lines, test_lines.len());
            let hits = (hits, test_hits.len());
            let decisions = (decisions, test_decisions.len());
            mark_also_passed(&mut test_lines, lines, TEST_LINE_RECORD_SIZE);
            mark_also_passed(&mut test_hits, hits, TEST_HIT_RECORD_SIZE);
            mark_also_passed(&mut test_decisions, decisions, TEST_DECISION_RECORD_SIZE);
        }
        // Of this view's lists alone: the next has its own.
        relations.lists.clear();
        let_go(owned);
    }
    let (variant, model) =
        model_of_all.ok_or(CoverageIndexError::InvalidRecord("no view of every test"))?;
    let model = coverage_model_record(&variant, &model, &mut strings, &mut relations);
    let [blob, string_records] = strings.sections();
    let string_relations = relations.section();
    Ok(vec![
        blob,
        string_records,
        string_relations,
        QueryIndexSection {
            kind: SECTION_VIEW_SUMMARIES,
            record_size: SUMMARY_RECORD_SIZE as u32,
            count: usize_u64(summaries.len() / SUMMARY_RECORD_SIZE),
            bytes: summaries,
        },
        QueryIndexSection {
            kind: SECTION_FILE_GAPS,
            record_size: FILE_GAP_RECORD_SIZE as u32,
            count: usize_u64(gaps.len() / FILE_GAP_RECORD_SIZE),
            bytes: gaps,
        },
        QueryIndexSection {
            kind: SECTION_DECISION_GAPS,
            record_size: DECISION_GAP_RECORD_SIZE as u32,
            count: usize_u64(decision_gaps.len() / DECISION_GAP_RECORD_SIZE),
            bytes: decision_gaps,
        },
        QueryIndexSection {
            kind: SECTION_DIMENSIONS,
            record_size: DIMENSION_RECORD_SIZE as u32,
            count: usize_u64(dimensions.len() / DIMENSION_RECORD_SIZE),
            bytes: dimensions,
        },
        QueryIndexSection {
            kind: SECTION_PROJECTIONS,
            record_size: PROJECTION_RECORD_SIZE as u32,
            count: usize_u64(projection_records.len() / PROJECTION_RECORD_SIZE),
            bytes: projection_records,
        },
        QueryIndexSection {
            kind: SECTION_SCOPE_ENTRIES,
            record_size: SCOPE_ENTRY_RECORD_SIZE as u32,
            count: usize_u64(scope_entries.len() / SCOPE_ENTRY_RECORD_SIZE),
            bytes: scope_entries,
        },
        QueryIndexSection {
            kind: SECTION_CONFIDENCE,
            record_size: CONFIDENCE_RECORD_SIZE as u32,
            count: usize_u64(confidence_records.len() / CONFIDENCE_RECORD_SIZE),
            bytes: confidence_records,
        },
        QueryIndexSection {
            kind: SECTION_LINES,
            record_size: LINE_RECORD_SIZE as u32,
            count: usize_u64(line_records.len() / LINE_RECORD_SIZE),
            bytes: line_records,
        },
        QueryIndexSection {
            kind: SECTION_TEST_SUMMARIES,
            record_size: TEST_SUMMARY_RECORD_SIZE as u32,
            count: usize_u64(test_summaries.len() / TEST_SUMMARY_RECORD_SIZE),
            bytes: test_summaries,
        },
        QueryIndexSection {
            kind: SECTION_PHASE_SUMMARIES,
            record_size: PHASE_SUMMARY_RECORD_SIZE as u32,
            count: usize_u64(phase_summaries.len() / PHASE_SUMMARY_RECORD_SIZE),
            bytes: phase_summaries,
        },
        QueryIndexSection {
            kind: SECTION_ANCHORS,
            record_size: ANCHOR_RECORD_SIZE as u32,
            count: usize_u64(anchors.len() / ANCHOR_RECORD_SIZE),
            bytes: anchors,
        },
        QueryIndexSection {
            kind: SECTION_TEST_RETRIES,
            record_size: TEST_RETRY_RECORD_SIZE as u32,
            count: usize_u64(test_retries.len() / TEST_RETRY_RECORD_SIZE),
            bytes: test_retries,
        },
        QueryIndexSection {
            kind: SECTION_TEST_ATTEMPTS,
            record_size: TEST_ATTEMPT_RECORD_SIZE as u32,
            count: usize_u64(test_attempts.len() / TEST_ATTEMPT_RECORD_SIZE),
            bytes: test_attempts,
        },
        QueryIndexSection {
            kind: SECTION_TEST_LINES,
            record_size: TEST_LINE_RECORD_SIZE as u32,
            count: usize_u64(test_lines.len() / TEST_LINE_RECORD_SIZE),
            bytes: test_lines,
        },
        QueryIndexSection {
            kind: SECTION_TEST_HITS,
            record_size: TEST_HIT_RECORD_SIZE as u32,
            count: usize_u64(test_hits.len() / TEST_HIT_RECORD_SIZE),
            bytes: test_hits,
        },
        QueryIndexSection {
            kind: SECTION_TEST_DECISIONS,
            record_size: TEST_DECISION_RECORD_SIZE as u32,
            count: usize_u64(test_decisions.len() / TEST_DECISION_RECORD_SIZE),
            bytes: test_decisions,
        },
        QueryIndexSection {
            kind: SECTION_TEST_VECTORS,
            record_size: TEST_VECTOR_RECORD_SIZE as u32,
            count: usize_u64(test_vectors.len() / TEST_VECTOR_RECORD_SIZE),
            bytes: test_vectors,
        },
        QueryIndexSection {
            kind: SECTION_VECTOR_VALUES,
            record_size: 1,
            count: usize_u64(vector_values.len()),
            bytes: vector_values,
        },
        QueryIndexSection {
            kind: SECTION_HIT_METADATA,
            record_size: HIT_METADATA_RECORD_SIZE as u32,
            count: usize_u64(hit_metadata.len() / HIT_METADATA_RECORD_SIZE),
            bytes: hit_metadata,
        },
        QueryIndexSection {
            kind: SECTION_DECISION_METADATA,
            record_size: DECISION_METADATA_RECORD_SIZE as u32,
            count: usize_u64(decision_metadata.len() / DECISION_METADATA_RECORD_SIZE),
            bytes: decision_metadata,
        },
        QueryIndexSection {
            kind: SECTION_DECISION_DETAILS,
            record_size: DECISION_DETAIL_RECORD_SIZE as u32,
            count: usize_u64(decision_details.len() / DECISION_DETAIL_RECORD_SIZE),
            bytes: decision_details,
        },
        QueryIndexSection {
            kind: SECTION_DECISION_VECTOR_OBSERVATIONS,
            record_size: DECISION_VECTOR_OBSERVATION_RECORD_SIZE as u32,
            count: usize_u64(
                decision_vector_observations.len() / DECISION_VECTOR_OBSERVATION_RECORD_SIZE,
            ),
            bytes: decision_vector_observations,
        },
        QueryIndexSection {
            kind: SECTION_DECISION_CONDITIONS,
            record_size: DECISION_CONDITION_RECORD_SIZE as u32,
            count: usize_u64(decision_conditions.len() / DECISION_CONDITION_RECORD_SIZE),
            bytes: decision_conditions,
        },
        QueryIndexSection {
            kind: SECTION_LIMITATIONS,
            record_size: LIMITATION_RECORD_SIZE as u32,
            count: usize_u64(limitations.len() / LIMITATION_RECORD_SIZE),
            bytes: limitations,
        },
        QueryIndexSection {
            kind: SECTION_COVERAGE_MODEL,
            record_size: COVERAGE_MODEL_RECORD_SIZE as u32,
            count: 1,
            bytes: model.to_vec(),
        },
    ])
}

pub struct CoverageIndex<'a> {
    index: &'a QueryIndex,
}

impl<'a> CoverageIndex<'a> {
    /// A section `new` found with its record size: every section a reader
    /// asks for is one it checked, so the lookup cannot miss.
    fn section(&self, kind: u32) -> crate::query_index::SectionDescriptor {
        self.index
            .descriptor(kind)
            .expect("every section a reader asks for was found when the index was opened")
    }

    /// Nothing, or the error a test fault makes the read `operation` fail
    /// with where the caller of a `#[track_caller]` reader is: every record
    /// was checked when the index was opened, so only a fault fails one.
    #[track_caller]
    fn readable(&self, operation: &'static str) -> Result<(), CoverageIndexError> {
        if crate::fault::injected_here("coverage-index-read", operation) {
            return Err(CoverageIndexError::InvalidRecord("injected"));
        }
        Ok(())
    }

    pub fn new(index: &'a QueryIndex) -> Result<Self, CoverageIndexError> {
        // A test fault refuses every index, so each command's answer to one
        // it cannot read runs under test.
        if crate::fault::injected("coverage-index") {
            return Err(CoverageIndexError::InvalidRecord("record size"));
        }
        for (kind, size) in [
            (SECTION_STRINGS, STRING_RECORD_SIZE),
            (SECTION_VIEW_SUMMARIES, SUMMARY_RECORD_SIZE),
            (SECTION_FILE_GAPS, FILE_GAP_RECORD_SIZE),
            (SECTION_DECISION_GAPS, DECISION_GAP_RECORD_SIZE),
            (SECTION_DIMENSIONS, DIMENSION_RECORD_SIZE),
            (SECTION_PROJECTIONS, PROJECTION_RECORD_SIZE),
            (SECTION_SCOPE_ENTRIES, SCOPE_ENTRY_RECORD_SIZE),
            (SECTION_CONFIDENCE, CONFIDENCE_RECORD_SIZE),
            (SECTION_LINES, LINE_RECORD_SIZE),
            (SECTION_TEST_SUMMARIES, TEST_SUMMARY_RECORD_SIZE),
            (SECTION_PHASE_SUMMARIES, PHASE_SUMMARY_RECORD_SIZE),
            (SECTION_ANCHORS, ANCHOR_RECORD_SIZE),
            (SECTION_TEST_RETRIES, TEST_RETRY_RECORD_SIZE),
            (SECTION_TEST_ATTEMPTS, TEST_ATTEMPT_RECORD_SIZE),
            (SECTION_TEST_LINES, TEST_LINE_RECORD_SIZE),
            (SECTION_TEST_HITS, TEST_HIT_RECORD_SIZE),
            (SECTION_TEST_DECISIONS, TEST_DECISION_RECORD_SIZE),
            (SECTION_TEST_VECTORS, TEST_VECTOR_RECORD_SIZE),
            (SECTION_VECTOR_VALUES, 1),
            (SECTION_HIT_METADATA, HIT_METADATA_RECORD_SIZE),
            (SECTION_DECISION_METADATA, DECISION_METADATA_RECORD_SIZE),
            (SECTION_DECISION_DETAILS, DECISION_DETAIL_RECORD_SIZE),
            (
                SECTION_DECISION_VECTOR_OBSERVATIONS,
                DECISION_VECTOR_OBSERVATION_RECORD_SIZE,
            ),
            (SECTION_DECISION_CONDITIONS, DECISION_CONDITION_RECORD_SIZE),
            (SECTION_LIMITATIONS, LIMITATION_RECORD_SIZE),
            (SECTION_COVERAGE_MODEL, COVERAGE_MODEL_RECORD_SIZE),
            (SECTION_MUTATION, MUTATION_RECORD_SIZE),
            (SECTION_MUTATION_FILES, MUTATION_FILE_RECORD_SIZE),
            (SECTION_MUTANTS, MUTANT_RECORD_SIZE),
            (SECTION_MUTANT_TEXT, 1),
        ] {
            if index.descriptor(kind)?.record_size as usize != size {
                return Err(CoverageIndexError::InvalidRecord("record size"));
            }
        }
        index.descriptor(SECTION_STRING_BYTES)?;
        if index.descriptor(SECTION_STRING_RELATIONS)?.record_size != 4 {
            return Err(CoverageIndexError::InvalidRecord(
                "string-relation record size",
            ));
        }
        Ok(Self { index })
    }

    #[track_caller]
    pub fn model(&self) -> Result<IndexedCoverageModel, CoverageIndexError> {
        self.readable("model")?;
        let descriptor = self.section(SECTION_COVERAGE_MODEL);
        if descriptor.count != 1 {
            return Err(CoverageIndexError::InvalidRecord(
                "coverage model record count",
            ));
        }
        let record = self.index.record(SECTION_COVERAGE_MODEL, 0)?;
        if record[12..16].iter().any(|byte| *byte != 0) {
            return Err(CoverageIndexError::InvalidRecord(
                "coverage model reserved bytes",
            ));
        }
        Ok(IndexedCoverageModel {
            schema_version: COVERAGE_MODEL_SCHEMA_VERSION,
            variant: self.string(get_u32(record, 0))?,
            name: self.string(get_u32(record, 4))?,
            completeness_meaning: self.string(get_u32(record, 8))?,
            measured: self.relation_strings(get_u64(record, 16), get_u64(record, 24))?,
            not_measured: self.relation_strings(get_u64(record, 32), get_u64(record, 40))?,
        })
    }

    /// Whether a string is `expected`, compared in place: a filter asks this
    /// of every record, and copying each one out to compare it was most of
    /// a one-file query's time.
    fn string_equals(&self, id: u32, expected: &str) -> Result<bool, CoverageIndexError> {
        let record = self.index.record(SECTION_STRINGS, u64::from(id))?;
        let length = u64::from(get_u32(record, 8));
        if length != expected.len() as u64 {
            return Ok(false);
        }
        let value = self
            .index
            .bytes(SECTION_STRING_BYTES, get_u64(record, 0), length)?;
        Ok(value == expected.as_bytes())
    }

    fn string(&self, id: u32) -> Result<String, CoverageIndexError> {
        let record = self.index.record(SECTION_STRINGS, u64::from(id))?;
        if record[12..].iter().any(|byte| *byte != 0) {
            return Err(CoverageIndexError::InvalidRecord("string reserved bytes"));
        }
        let offset = get_u64(record, 0);
        let length = u64::from(get_u32(record, 8));
        let value = self.index.bytes(SECTION_STRING_BYTES, offset, length)?;
        std::str::from_utf8(value)
            .map(str::to_owned)
            .map_err(|_| CoverageIndexError::InvalidUtf8)
    }

    #[track_caller]
    pub fn summary(&self, view: CoverageViewId) -> Result<CoverageSummary, CoverageIndexError> {
        self.readable("summary")?;
        let descriptor = self.section(SECTION_VIEW_SUMMARIES);
        if descriptor.count != 3 {
            return Err(CoverageIndexError::InvalidRecord("summary view count"));
        }
        let mut found = None;
        for index in 0..3 {
            let record = self.index.record(SECTION_VIEW_SUMMARIES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[3] != 0 || record[12..16].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("summary reserved bytes"));
            }
            self.string(get_u32(record, 4))?;
            self.string(get_u32(record, 8))?;
            let count = |offset: usize| -> Result<CoverageCount, CoverageIndexError> {
                let covered = get_usize(record, offset);
                let total = get_usize(record, offset + 8);
                if covered > total {
                    return Err(CoverageIndexError::InvalidRecord("covered exceeds total"));
                }
                Ok(CoverageCount {
                    covered,
                    total,
                    percentage: percentage(covered, total),
                })
            };
            let value = |offset: usize| get_usize(record, offset);
            let conditions = value(40);
            let covered_conditions = value(48);
            if covered_conditions > conditions {
                return Err(CoverageIndexError::InvalidRecord(
                    "covered conditions exceed total",
                ));
            }
            let decisions = value(16);
            let executed_decisions = value(24);
            let covered_decisions = value(32);
            if covered_decisions > executed_decisions || executed_decisions > decisions {
                return Err(CoverageIndexError::InvalidRecord("decision count ordering"));
            }
            let summary = CoverageSummary {
                unmeasured_obligations: None,
                exact_fraction_pct: None,
                decisions,
                executed_decisions,
                covered_decisions,
                conditions,
                covered_conditions,
                condition_coverage_pct: percentage(covered_conditions, conditions),
                lines: count(56)?,
                statements: count(72)?,
                functions: count(88)?,
                branches: count(104)?,
                decision_outcomes: count(120)?,
                condition_outcomes: count(136)?,
                value_selections: count(152)?,
                coverage_complete: bool_field(record[1])?,
                completeness_blocked: match record[2] {
                    0 => None,
                    1 => Some(false),
                    2 => Some(true),
                    _ => return Err(CoverageIndexError::InvalidRecord("optional boolean")),
                },
            };
            if found.replace(summary).is_some() {
                return Err(CoverageIndexError::InvalidRecord("duplicate coverage view"));
            }
        }
        found.ok_or(CoverageIndexError::InvalidRecord("missing coverage view"))
    }

    #[track_caller]
    pub fn file_gaps(
        &self,
        view: CoverageViewId,
        kind: Option<&str>,
        runner: Option<&str>,
    ) -> Result<Vec<IndexedFileGap>, CoverageIndexError> {
        self.readable("file_gaps")?;
        let descriptor = self.section(SECTION_FILE_GAPS);
        let mut gaps = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_FILE_GAPS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[1..4].iter().any(|byte| *byte != 0)
                || record[60..64].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("file-gap reserved bytes"));
            }
            let number = |offset: usize| get_usize(record, offset);
            let mask = get_u32(record, 56);
            if mask & !15 != 0 {
                return Err(CoverageIndexError::InvalidRecord("limitation mask"));
            }
            let measurement_limitations = number(48);
            if (measurement_limitations == 0) != (mask == 0) {
                return Err(CoverageIndexError::InvalidRecord(
                    "limitation count and kinds disagree",
                ));
            }
            let uncovered_lines = number(8);
            let uncovered_statements = number(16);
            let uncovered_functions = number(24);
            let missing_branches = number(32);
            let missing_mcdc_conditions = number(40);
            let score = number(64);
            // Counts a damaged record could carry would overflow the sum.
            let expected_score = [
                (uncovered_lines, 1),
                (uncovered_functions, 2),
                (missing_branches, 2),
                (missing_mcdc_conditions, 3),
                (measurement_limitations, 3),
            ]
            .into_iter()
            .try_fold(0usize, |sum, (count, weight)| {
                count
                    .checked_mul(weight)
                    .and_then(|part| sum.checked_add(part))
            });
            if expected_score != Some(score) {
                return Err(CoverageIndexError::InvalidRecord("file-gap score"));
            }
            let record_kind = self.optional_string(get_u32(record, 72))?;
            let record_runner = self.optional_string(get_u32(record, 76))?;
            if record_kind.as_deref() != kind || record_runner.as_deref() != runner {
                continue;
            }
            let mut limitation_kinds = Vec::new();
            for (bit, kind) in [
                (1, "dynamic-code"),
                (2, "semantic-safety"),
                (4, "source-scope"),
                (8, "unknown"),
            ] {
                if mask & bit != 0 {
                    limitation_kinds.push(kind.into());
                }
            }
            let totals = IndexedGapDimensions {
                lines: number(160),
                statements: number(168),
                functions: number(176),
                branches: number(184),
                mcdc_conditions: number(192),
            };
            let covered = |total: usize, missing: usize| {
                total
                    .checked_sub(missing)
                    .ok_or(CoverageIndexError::InvalidRecord("file-gap totals"))
            };
            gaps.push(IndexedFileGap {
                view,
                file: self.string(get_u32(record, 4))?,
                uncovered_lines,
                uncovered_statements,
                uncovered_functions,
                missing_branches,
                missing_mcdc_conditions,
                measurement_limitations,
                limitation_kinds,
                covered_by_other_tests: IndexedGapDimensions {
                    lines: number(80),
                    statements: number(88),
                    functions: number(96),
                    branches: number(104),
                    mcdc_conditions: number(112),
                },
                uncovered_everywhere: IndexedGapDimensions {
                    lines: number(120),
                    statements: number(128),
                    functions: number(136),
                    branches: number(144),
                    mcdc_conditions: number(152),
                },
                totals: totals.clone(),
                covered: IndexedGapDimensions {
                    lines: covered(totals.lines, uncovered_lines)?,
                    statements: covered(totals.statements, uncovered_statements)?,
                    functions: covered(totals.functions, uncovered_functions)?,
                    branches: covered(totals.branches, missing_branches)?,
                    mcdc_conditions: covered(totals.mcdc_conditions, missing_mcdc_conditions)?,
                },
                score,
            });
        }
        gaps.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| left.file.cmp(&right.file))
        });
        Ok(gaps)
    }

    fn optional_string(&self, id: u32) -> Result<Option<String>, CoverageIndexError> {
        if id == NO_STRING {
            Ok(None)
        } else {
            self.string(id).map(Some)
        }
    }

    fn relation_ids(&self, offset: u64, count: u64) -> Result<IdList, CoverageIndexError> {
        Ok(self
            .relation_strings(offset, count)?
            .into_iter()
            .map(Id::from)
            .collect())
    }

    fn relation_strings(&self, offset: u64, count: u64) -> Result<Vec<String>, CoverageIndexError> {
        let end = offset
            .checked_add(count)
            .ok_or(CoverageIndexError::SizeOverflow)?;
        let descriptor = self.section(SECTION_STRING_RELATIONS);
        if end > descriptor.count {
            return Err(CoverageIndexError::InvalidRecord("string relation range"));
        }
        (offset..end)
            .map(|index| {
                let record = self.index.record(SECTION_STRING_RELATIONS, index)?;
                self.string(get_u32(record, 0))
            })
            .collect()
    }

    #[track_caller]
    pub fn projection(
        &self,
        view: CoverageViewId,
        kind: Option<&str>,
        runner: Option<&str>,
    ) -> Result<IndexedProjection, CoverageIndexError> {
        self.readable("projection")?;
        let descriptor = self.section(SECTION_PROJECTIONS);
        let mut found = None;
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_PROJECTIONS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[38..40].iter().any(|byte| *byte != 0)
                || record[518..520].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "projection reserved bytes",
                ));
            }
            let record_kind = self.optional_string(get_u32(record, 4))?;
            let record_runner = self.optional_string(get_u32(record, 8))?;
            if record_kind.as_deref() != kind || record_runner.as_deref() != runner {
                continue;
            }
            if found.is_some() {
                return Err(CoverageIndexError::InvalidRecord(
                    "duplicate coverage projection",
                ));
            }
            let number = |offset: usize| get_usize(record, offset);
            let limitations = number(192);
            let evidence_corruptions = number(200);
            let blocking = number(208);
            let declared = number(528);
            if blocking + declared != limitations + evidence_corruptions {
                return Err(CoverageIndexError::InvalidRecord(
                    "measurement blocking count",
                ));
            }
            let mut transport_values = (0..8)
                .map(|index| number(408 + index * 8))
                .collect::<Vec<_>>();
            transport_values.push(number(536));
            let transport = if bool_field(record[1])? {
                Some(TransportStats {
                    processes: transport_values[0],
                    child_launches: transport_values[1],
                    remote_launches: transport_values[2],
                    workspace_capabilities: transport_values[3],
                    guest_processes: transport_values[8],
                    scoped_server_records: transport_values[4],
                    background_server_records: transport_values[5],
                    corrupt_records: transport_values[6],
                    corrupt_files: transport_values[7],
                })
            } else {
                if transport_values.iter().any(|value| *value != 0) {
                    return Err(CoverageIndexError::InvalidRecord("transport presence flag"));
                }
                None
            };
            let has_scope = bool_field(record[2])?;
            // The kind byte names source discovery, the only scope there is.
            let scope_kind = match record[3] {
                0 => false,
                1 => true,
                _ => return Err(CoverageIndexError::InvalidRecord("coverage scope kind")),
            };
            // Where a compiler scope kept its unit and completeness, and an
            // assertion map its credited lines and conditions: reserved.
            if get_u32(record, 512) != NO_STRING
                || record[516] != 0
                || record[517] != 0
                || number(304) != 0
                || number(312) != 0
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "projection reserved bytes",
                ));
            }
            let scope_mode = self.optional_string(get_u32(record, 16))?;
            let scope_language = self.optional_string(get_u32(record, 504))?;
            let scope_model = self.optional_string(get_u32(record, 508))?;
            if has_scope != (scope_kind && scope_language.is_some() && scope_model.is_some()) {
                return Err(CoverageIndexError::InvalidRecord("scope presence flag"));
            }
            let source_scope = if scope_kind {
                let Some(mode) = scope_mode else {
                    return Err(CoverageIndexError::InvalidRecord(
                        "source-discovery scope shape",
                    ));
                };
                Some(IndexedSourceScope {
                    kind: "source-discovery".into(),
                    language: scope_language.expect("validated scope language"),
                    model: scope_model.expect("validated scope model"),
                    mode,
                    roots: self
                        .relation_strings(get_u64(record, 24), u64::from(get_u32(record, 32)))?,
                    included: number(480),
                    excluded: number(488),
                    ambiguous: number(496),
                })
            } else {
                if get_u32(record, 32) != 0
                    || scope_mode.is_some()
                    || scope_language.is_some()
                    || scope_model.is_some()
                    || number(480) != 0
                    || number(488) != 0
                    || number(496) != 0
                {
                    return Err(CoverageIndexError::InvalidRecord("absent scope data"));
                }
                None
            };
            let empty_evidence_tests = number(472);
            let first_empty_evidence_test = self.optional_string(get_u32(record, 20))?;
            if (empty_evidence_tests == 0) != first_empty_evidence_test.is_none() {
                return Err(CoverageIndexError::InvalidRecord(
                    "empty-evidence diagnostic identity",
                ));
            }
            found = Some(IndexedProjection {
                view,
                kind: record_kind,
                runner: record_runner,
                generated_at: self.string(get_u32(record, 12))?,
                summary: decode_summary(record, 36, 40)?,
                measurement: IndexedMeasurement {
                    complete: blocking == 0,
                    limitations,
                    evidence_corruptions,
                    blocking,
                    declared,
                    files: number(216),
                    by_kind: IndexedMeasurementKinds {
                        dynamic_code: number(224),
                        semantic_safety: number(232),
                        source_scope: number(240),
                    },
                },
                attribution: IndexedAttribution {
                    browser_explicit: number(248),
                    browser_fallback: number(256),
                    server_explicit: number(264),
                    server_fallback: number(272),
                },
                transport,
                empty_evidence_tests,
                first_empty_evidence_test,
                confidence: IndexedSummaryConfidence {
                    lines: IndexedConfidenceLines {
                        unexecuted: number(280),
                        executed: number(288),
                        action: number(296),
                    },
                },
                files_with_gaps: number(320),
                files_with_coverage_gaps: number(328),
                tests: number(336),
                setups: number(344),
                test_outcomes: {
                    let mut outcomes = IndexedOutcomeCounts {
                        passed: number(352),
                        failed: number(360),
                        flaky: number(368),
                        skipped: number(376),
                        timed_out: number(384),
                        interrupted: number(392),
                        unknown: number(400),
                        unstarted: number(520),
                        todo: 0,
                    };
                    // The projection record has no slot left, so todo is the
                    // tests no other outcome counts; zero in older indexes.
                    outcomes.todo = number(336).saturating_sub(
                        outcomes.passed
                            + outcomes.failed
                            + outcomes.flaky
                            + outcomes.skipped
                            + outcomes.timed_out
                            + outcomes.interrupted
                            + outcomes.unknown
                            + outcomes.unstarted,
                    );
                    outcomes
                },
                source_scope,
            });
        }
        found.ok_or(CoverageIndexError::InvalidRecord(
            "missing coverage projection",
        ))
    }

    #[track_caller]
    pub fn decision_gaps(
        &self,
        view: CoverageViewId,
        kind: Option<&str>,
        runner: Option<&str>,
        file: &str,
    ) -> Result<Vec<IndexedDecisionGap>, CoverageIndexError> {
        self.readable("decision_gaps")?;
        let descriptor = self.section(SECTION_DECISION_GAPS);
        let mut decisions = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_DECISION_GAPS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[1..4].iter().any(|byte| *byte != 0)
                || record[28..32].iter().any(|byte| *byte != 0)
                || record[64..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "decision-gap reserved bytes",
                ));
            }
            let record_kind = self.optional_string(get_u32(record, 4))?;
            let record_runner = self.optional_string(get_u32(record, 8))?;
            if record_kind.as_deref() != kind || record_runner.as_deref() != runner {
                continue;
            }
            let record_file = self.string(get_u32(record, 16))?;
            if record_file != file {
                continue;
            }
            let number = |offset: usize| get_usize(record, offset);
            let conditions = number(48);
            let missing_conditions = number(56);
            if conditions == 0 || missing_conditions > conditions {
                return Err(CoverageIndexError::InvalidRecord(
                    "decision condition counts",
                ));
            }
            decisions.push(IndexedDecisionGap {
                view,
                file: record_file,
                id: self.string(get_u32(record, 12))?,
                line: number(32),
                column: number(40),
                kind: self.string(get_u32(record, 20))?,
                conditions,
                missing_conditions,
                source: self.string(get_u32(record, 24))?,
            });
        }
        Ok(decisions)
    }

    #[track_caller]
    pub fn dimensions(
        &self,
        view: CoverageViewId,
        dimension: CoverageDimension,
    ) -> Result<Vec<IndexedDimensionCoverage>, CoverageIndexError> {
        self.readable("dimensions")?;
        let descriptor = self.section(SECTION_DIMENSIONS);
        let mut values = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_DIMENSIONS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            let record_dimension = match record[1] {
                0 => CoverageDimension::Kind,
                1 => CoverageDimension::Runner,
                2 => CoverageDimension::Tests,
                _ => return Err(CoverageIndexError::InvalidRecord("dimension type")),
            };
            if record_dimension != dimension {
                continue;
            }
            if record[26..32].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord(
                    "dimension reserved bytes",
                ));
            }
            let name = self.string(get_u32(record, 4))?;
            values.push(IndexedDimensionCoverage {
                kind: (dimension == CoverageDimension::Kind).then(|| name.clone()),
                runner: (dimension == CoverageDimension::Runner).then_some(name),
                tests: get_usize(record, 8),
                setups: get_usize(record, 16),
                attributed: get_usize(record, 184),
                summary: decode_summary(record, 24, 32)?,
            });
        }
        Ok(values)
    }

    #[track_caller]
    pub fn scope_entries(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedScopeEntry>, CoverageIndexError> {
        self.readable("scope_entries")?;
        let descriptor = self.section(SECTION_SCOPE_ENTRIES);
        let mut entries = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_SCOPE_ENTRIES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[28..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "source-scope reserved bytes",
                ));
            }
            let status = match record[1] {
                0 => "included",
                1 => "excluded",
                2 => "ambiguous",
                _ => return Err(CoverageIndexError::InvalidRecord("source-scope status")),
            };
            let measurement_limitations = get_usize(record, 16);
            let mask = get_u32(record, 24);
            if mask & !15 != 0 || (measurement_limitations == 0) != (mask == 0) {
                return Err(CoverageIndexError::InvalidRecord(
                    "source-scope limitation annotation",
                ));
            }
            let mut limitation_kinds = Vec::new();
            for (bit, kind) in [
                (1, "dynamic-code"),
                (2, "semantic-safety"),
                (4, "source-scope"),
                (8, "unknown"),
            ] {
                if mask & bit != 0 {
                    limitation_kinds.push(kind.into());
                }
            }
            entries.push(IndexedScopeEntry {
                file: self.string(get_u32(record, 4))?,
                status: status.into(),
                reason: self.string(get_u32(record, 8))?,
                package_root: self.optional_string(get_u32(record, 12))?,
                measurement_limitations,
                limitation_kinds,
            });
        }
        Ok(entries)
    }

    fn confidence(
        &self,
        index: u64,
    ) -> Result<crate::coverage_report::CoverageConfidence, CoverageIndexError> {
        let record = self.index.record(SECTION_CONFIDENCE, index)?;
        if record[2..8].iter().any(|byte| *byte != 0)
            || record[24..40].iter().any(|byte| *byte != 0)
            || record[72..].iter().any(|byte| *byte != 0)
            || record[1] & !11 != 0
        {
            return Err(CoverageIndexError::InvalidRecord("confidence record"));
        }
        let values = [0, 2, 3]
            .into_iter()
            .map(|index| {
                self.relation_strings(
                    get_u64(record, 8 + index * 16),
                    get_u64(record, 16 + index * 16),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(crate::coverage_report::CoverageConfidence {
            level: match record[0] {
                0 => "unexecuted",
                1 => "executed",
                2 => "action",
                _ => return Err(CoverageIndexError::InvalidRecord("confidence level")),
            }
            .into(),
            setup_only: record[1] & 1 != 0,
            background_only: record[1] & 2 != 0,
            e2e: record[1] & 8 != 0,
            tests: values[0].iter().map(Id::from).collect(),
            runners: values[1].clone(),
            kinds: values[2].clone(),
        })
    }

    #[track_caller]
    pub fn line(
        &self,
        view: CoverageViewId,
        file: &str,
        line: usize,
    ) -> Result<Option<IndexedLine>, CoverageIndexError> {
        self.readable("line")?;
        let descriptor = self.section(SECTION_LINES);
        let mut found = None;
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_LINES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[3] != 0 || record[56..].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("line record"));
            }
            let record_file = self.string(get_u32(record, 4))?;
            let record_line = get_usize(record, 8);
            if record_file != file || record_line != line {
                continue;
            }
            if found.is_some() {
                return Err(CoverageIndexError::InvalidRecord("duplicate line"));
            }
            found = Some(IndexedLine {
                file: record_file,
                line: record_line,
                covered: bool_field(record[1])?,
                measured: !bool_field(record[2])?,
                tests: self.relation_strings(get_u64(record, 16), get_u64(record, 24))?,
                phases: self.relation_strings(get_u64(record, 32), get_u64(record, 40))?,
                confidence: self.confidence(get_u64(record, 48))?,
            });
        }
        Ok(found)
    }

    #[track_caller]
    pub fn lines(&self, view: CoverageViewId) -> Result<Vec<IndexedLine>, CoverageIndexError> {
        self.readable("lines")?;
        self.lines_where(view, None, true)
    }

    /// `lines`, without the tests, phases and confidence of each (left
    /// empty): what comparing two whole runs reads, without decoding which of
    /// thousands of tests ran each line.
    #[track_caller]
    pub fn line_places(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedLine>, CoverageIndexError> {
        self.readable("line_places")?;
        self.lines_where(view, None, false)
    }

    /// `lines`, of one file only: records of other files are skipped before anything in them is decoded.
    #[track_caller]
    pub fn lines_in_file(
        &self,
        view: CoverageViewId,
        file: &str,
    ) -> Result<Vec<IndexedLine>, CoverageIndexError> {
        self.readable("lines_in_file")?;
        self.lines_where(view, Some(file), true)
    }

    fn lines_where(
        &self,
        view: CoverageViewId,
        file: Option<&str>,
        relations: bool,
    ) -> Result<Vec<IndexedLine>, CoverageIndexError> {
        let descriptor = self.section(SECTION_LINES);
        let mut lines = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_LINES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if let Some(file) = file
                && !self.string_equals(get_u32(record, 4), file)?
            {
                continue;
            }
            if record[3] != 0 || record[56..].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("line record"));
            }
            let mut line = IndexedLine {
                file: self.string(get_u32(record, 4))?,
                line: get_usize(record, 8),
                covered: bool_field(record[1])?,
                measured: !bool_field(record[2])?,
                tests: Vec::new(),
                phases: Vec::new(),
                confidence: crate::coverage_report::CoverageConfidence::default(),
            };
            if relations {
                line.tests = self.relation_strings(get_u64(record, 16), get_u64(record, 24))?;
                line.phases = self.relation_strings(get_u64(record, 32), get_u64(record, 40))?;
                line.confidence = self.confidence(get_u64(record, 48))?;
            }
            lines.push(line);
        }
        Ok(lines)
    }

    #[track_caller]
    pub fn test_summaries(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedTestSummary>, CoverageIndexError> {
        self.readable("test_summaries")?;
        let descriptor = self.section(SECTION_TEST_SUMMARIES);
        let mut tests = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_SUMMARIES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[36..40]
                .iter()
                .chain(&record[52..])
                .any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("test summary record"));
            }
            tests.push(IndexedTestSummary {
                id: self.string(get_u32(record, 4))?,
                name: self.string(get_u32(record, 8))?,
                file: self.optional_string(get_u32(record, 12))?,
                title: self.optional_string(get_u32(record, 16))?,
                role: match record[1] {
                    0 => "test",
                    1 => "setup",
                    2 => "background",
                    _ => return Err(CoverageIndexError::InvalidRecord("test role")),
                }
                .into(),
                attribution: match record[3] {
                    0 => crate::coverage_report::ATTRIBUTION_EXACT,
                    1 => crate::coverage_report::ATTRIBUTION_RUN_WIDE,
                    2 => crate::coverage_report::ATTRIBUTION_PARTIAL,
                    3 => crate::coverage_report::ATTRIBUTION_BY_TIME,
                    _ => return Err(CoverageIndexError::InvalidRecord("test attribution")),
                }
                .into(),
                outcome: match record[2] {
                    0 => "passed",
                    1 => "failed",
                    2 => "flaky",
                    3 => "skipped",
                    4 => "timedOut",
                    5 => "interrupted",
                    6 => "unknown",
                    7 => "unstarted",
                    8 => "todo",
                    _ => return Err(CoverageIndexError::InvalidRecord("test outcome")),
                }
                .into(),
                provenance: crate::coverage_report::TestProvenance {
                    runner: self.string(get_u32(record, 20))?,
                    kind: self.string(get_u32(record, 24))?,
                    project: self.optional_string(get_u32(record, 28))?,
                    source: self.string(get_u32(record, 32))?,
                    tags: self
                        .relation_strings(get_u64(record, 40), u64::from(get_u32(record, 48)))?,
                },
            });
        }
        Ok(tests)
    }

    fn test_vector(&self, index: u64) -> Result<McdcVector, CoverageIndexError> {
        let record = self.index.record(SECTION_TEST_VECTORS, index)?;
        if record[1..8].iter().any(|byte| *byte != 0) {
            return Err(CoverageIndexError::InvalidRecord("test vector record"));
        }
        let offset = get_u64(record, 8);
        let count = get_u64(record, 16);
        let descriptor = self.section(SECTION_VECTOR_VALUES);
        let end = offset
            .checked_add(count)
            .ok_or(CoverageIndexError::InvalidRecord("vector value range"))?;
        if end > descriptor.count {
            return Err(CoverageIndexError::InvalidRecord("vector value range"));
        }
        let mut values = Vec::with_capacity(count as usize);
        for index in offset..end {
            values.push(match self.index.record(SECTION_VECTOR_VALUES, index)?[0] {
                0 => None,
                1 => Some(false),
                2 => Some(true),
                _ => return Err(CoverageIndexError::InvalidRecord("vector value")),
            });
        }
        Ok(McdcVector {
            values,
            outcome: bool_field(record[0])?,
        })
    }

    #[track_caller]
    pub fn test_details(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedTestDetail>, CoverageIndexError> {
        self.readable("test_details")?;
        let summaries = self.test_summaries(view)?;
        let positions = summaries
            .iter()
            .enumerate()
            .map(|(index, test)| (test.id.clone(), index))
            .collect::<HashMap<_, _>>();
        if positions.len() != summaries.len() {
            return Err(CoverageIndexError::InvalidRecord("duplicate test summary"));
        }
        let mut details = summaries
            .into_iter()
            .map(|summary| IndexedTestDetail {
                summary,
                retries: Vec::new(),
                attempts: Vec::new(),
                hits: Vec::new(),
                decisions: Vec::new(),
                lines: Vec::new(),
            })
            .collect::<Vec<_>>();
        let position = |record: &[u8]| -> Result<Option<usize>, CoverageIndexError> {
            if CoverageViewId::try_from(record[0])? != view {
                return Ok(None);
            }
            let id = self.string(get_u32(record, 4))?;
            positions
                .get(&id)
                .copied()
                .map(Some)
                .ok_or(CoverageIndexError::InvalidRecord("unknown test relation"))
        };
        let descriptor = self.section(SECTION_TEST_RETRIES);
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_RETRIES, index)?;
            if record[1..4].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("test retry record"));
            }
            if let Some(position) = position(record)? {
                details[position].retries.push(get_usize(record, 8));
            }
        }
        let descriptor = self.section(SECTION_TEST_ATTEMPTS);
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_ATTEMPTS, index)?;
            if record[1..4].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("test attempt record"));
            }
            if let Some(position) = position(record)? {
                details[position]
                    .attempts
                    .push(crate::coverage_report::TestAttempt {
                        retry: get_usize(record, 8),
                        status: self.string(get_u32(record, 16))?,
                        expected_status: self.optional_string(get_u32(record, 20))?,
                    });
            }
        }
        // A whole view's record of a test's lines, hits or decisions may be
        // the passed view's too (`ALSO_PASSED`).
        let shared_position = |record: &[u8]| -> Result<Option<usize>, CoverageIndexError> {
            let owner = CoverageViewId::try_from(record[0])?;
            let also_passed = match record[1] {
                0 => false,
                ALSO_PASSED if owner == CoverageViewId::All => true,
                _ => return Err(CoverageIndexError::InvalidRecord("shared test record")),
            };
            if owner != view && !(also_passed && view == CoverageViewId::Passed) {
                return Ok(None);
            }
            let id = self.string(get_u32(record, 4))?;
            positions
                .get(&id)
                .copied()
                .map(Some)
                .ok_or(CoverageIndexError::InvalidRecord("unknown test relation"))
        };
        let descriptor = self.section(SECTION_TEST_LINES);
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_LINES, index)?;
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[12..16].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("test line record"));
            }
            if let Some(position) = shared_position(record)? {
                details[position]
                    .lines
                    .push(crate::coverage_report::SourceLine {
                        file: self.string(get_u32(record, 8))?.into(),
                        line: get_usize(record, 16),
                    });
            }
        }
        let descriptor = self.section(SECTION_TEST_HITS);
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_HITS, index)?;
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[12..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("test hit record"));
            }
            if let Some(position) = shared_position(record)? {
                details[position]
                    .hits
                    .push(self.string(get_u32(record, 8))?);
            }
        }
        let descriptor = self.section(SECTION_TEST_DECISIONS);
        let vectors = self.section(SECTION_TEST_VECTORS).count;
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_TEST_DECISIONS, index)?;
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[12..16].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("test decision record"));
            }
            if let Some(position) = shared_position(record)? {
                let offset = get_u64(record, 16);
                let count = get_u64(record, 24);
                let end = offset
                    .checked_add(count)
                    .ok_or(CoverageIndexError::InvalidRecord("test vector range"))?;
                if end > vectors {
                    return Err(CoverageIndexError::InvalidRecord("test vector range"));
                }
                let mut observed = Vec::with_capacity(count as usize);
                for vector in offset..end {
                    observed.push(self.test_vector(vector)?);
                }
                details[position]
                    .decisions
                    .push(crate::coverage_report::TestDecisionResult {
                        id: self.string(get_u32(record, 8))?,
                        vectors: observed,
                    });
            }
        }
        Ok(details)
    }

    #[track_caller]
    pub fn hit_metadata(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedHitMetadata>, CoverageIndexError> {
        self.readable("hit_metadata")?;
        self.hit_metadata_where(view, None, true)
    }

    /// `hit_metadata`, without which tests reached each (left empty; how
    /// many did is `reached_by`): what comparing two whole runs reads.
    #[track_caller]
    pub fn hit_places(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedHitMetadata>, CoverageIndexError> {
        self.readable("hit_places")?;
        self.hit_metadata_where(view, None, false)
    }

    /// `hit_metadata`, of one file only: records of other files are skipped before anything in them is decoded.
    #[track_caller]
    pub fn hit_metadata_in_file(
        &self,
        view: CoverageViewId,
        file: &str,
    ) -> Result<Vec<IndexedHitMetadata>, CoverageIndexError> {
        self.readable("hit_metadata_in_file")?;
        self.hit_metadata_where(view, Some(file), true)
    }

    fn hit_metadata_where(
        &self,
        view: CoverageViewId,
        file: Option<&str>,
        relations: bool,
    ) -> Result<Vec<IndexedHitMetadata>, CoverageIndexError> {
        let descriptor = self.section(SECTION_HIT_METADATA);
        let mut metadata = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_HIT_METADATA, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if let Some(file) = file
                && !self.string_equals(get_u32(record, 8), file)?
            {
                continue;
            }
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[12..16].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("hit metadata record"));
            }
            let obligation = match record[1] {
                0 => "statement",
                1 => "function",
                2 => "branch",
                _ => return Err(CoverageIndexError::InvalidRecord("hit obligation")),
            };
            let metadata_label = self.optional_string(get_u32(record, 36))?;
            metadata.push(IndexedHitMetadata {
                id: self.string(get_u32(record, 4))?,
                obligation: obligation.into(),
                file: self.string(get_u32(record, 8))?,
                line: get_usize(record, 16),
                column: get_usize(record, 24),
                branch_kind: self.optional_string(get_u32(record, 32))?,
                label: (obligation != "branch")
                    .then_some(metadata_label.clone())
                    .flatten(),
                alternative: self.optional_string(get_u32(record, 40))?,
                parent_id: (obligation == "branch").then_some(metadata_label).flatten(),
                source: self.string(get_u32(record, 44))?,
                tests: Vec::new(),
                reached_by: get_u64(record, 56),
            });
            if relations {
                let tests = self.relation_strings(get_u64(record, 48), get_u64(record, 56))?;
                metadata.last_mut().expect("pushed above").tests = tests;
            }
        }
        Ok(metadata)
    }

    #[track_caller]
    pub fn limitations(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedLimitation>, CoverageIndexError> {
        self.readable("limitations")?;
        self.limitations_where(view, None)
    }

    /// `limitations`, of one file only: records of other files are skipped before anything in them is decoded.
    #[track_caller]
    pub fn limitations_in_file(
        &self,
        view: CoverageViewId,
        file: &str,
    ) -> Result<Vec<IndexedLimitation>, CoverageIndexError> {
        self.readable("limitations_in_file")?;
        self.limitations_where(view, Some(file))
    }

    fn limitations_where(
        &self,
        view: CoverageViewId,
        file: Option<&str>,
    ) -> Result<Vec<IndexedLimitation>, CoverageIndexError> {
        let descriptor = self.section(SECTION_LIMITATIONS);
        let mut limitations = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_LIMITATIONS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if let Some(file) = file
                && !self.string_equals(get_u32(record, 12), file)?
            {
                continue;
            }
            if record[2..4].iter().any(|byte| *byte != 0)
                || record[40..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("limitation record"));
            }
            limitations.push(IndexedLimitation {
                id: self.string(get_u32(record, 4))?,
                kind: self.string(get_u32(record, 8))?,
                file: self.string(get_u32(record, 12))?,
                source: self.string(get_u32(record, 16))?,
                reason: self.string(get_u32(record, 20))?,
                line: get_usize(record, 24),
                column: get_usize(record, 32),
                blocking: bool_field(record[1])?,
            });
        }
        Ok(limitations)
    }

    #[track_caller]
    pub fn decision_metadata(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<crate::coverage_report::DecisionMeta>, CoverageIndexError> {
        self.readable("decision_metadata")?;
        let descriptor = self.section(SECTION_DECISION_METADATA);
        let mut metadata = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_DECISION_METADATA, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[1..4].iter().any(|byte| *byte != 0)
                || record[20..24].iter().any(|byte| *byte != 0)
                || record[56..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "decision metadata record",
                ));
            }
            metadata.push(crate::coverage_report::DecisionMeta {
                id: self.string(get_u32(record, 4))?,
                file: self.string(get_u32(record, 8))?,
                source: self.string(get_u32(record, 12))?,
                kind: self.string(get_u32(record, 16))?,
                line: get_usize(record, 24),
                column: get_usize(record, 32),
                conditions: self.relation_strings(get_u64(record, 40), get_u64(record, 48))?,
            });
        }
        Ok(metadata)
    }

    fn decision_vector_observation(
        &self,
        index: u64,
    ) -> Result<crate::coverage_report::VectorObservation, CoverageIndexError> {
        let record = self
            .index
            .record(SECTION_DECISION_VECTOR_OBSERVATIONS, index)?;
        Ok(crate::coverage_report::VectorObservation {
            confidence: self.confidence(get_u64(record, 0))?,
            vector: self.test_vector(get_u64(record, 8))?,
            tests: self.relation_ids(get_u64(record, 16), get_u64(record, 24))?,
            phases: self.relation_ids(get_u64(record, 32), get_u64(record, 40))?,
            explicit_phases: self.relation_ids(get_u64(record, 48), get_u64(record, 56))?,
        })
    }

    fn decision_condition(
        &self,
        index: u64,
    ) -> Result<crate::coverage_report::ConditionResult, CoverageIndexError> {
        let record = self.index.record(SECTION_DECISION_CONDITIONS, index)?;
        if record[0] & !5 != 0 || record[1..4].iter().any(|byte| *byte != 0) {
            return Err(CoverageIndexError::InvalidRecord(
                "decision condition record",
            ));
        }
        let has_witness = record[0] & 4 != 0;
        let witness = if has_witness {
            Some([
                self.test_vector(get_u64(record, 16))?,
                self.test_vector(get_u64(record, 24))?,
            ])
        } else {
            None
        };
        let first_tests = self.relation_strings(get_u64(record, 32), get_u64(record, 40))?;
        let second_tests = self.relation_strings(get_u64(record, 48), get_u64(record, 56))?;
        if !has_witness && (!first_tests.is_empty() || !second_tests.is_empty()) {
            return Err(CoverageIndexError::InvalidRecord(
                "condition witness tests without witness",
            ));
        }
        Ok(crate::coverage_report::ConditionResult {
            index: get_usize(record, 8),
            source: self.string(get_u32(record, 4))?,
            covered: record[0] & 1 != 0,
            witness,
            witness_tests: has_witness.then_some([
                first_tests.into_iter().map(Id::from).collect(),
                second_tests.into_iter().map(Id::from).collect(),
            ]),
        })
    }

    #[track_caller]
    pub fn decision_details(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<crate::coverage_report::DecisionResult>, CoverageIndexError> {
        self.readable("decision_details")?;
        self.decision_details_where(view, None)
    }

    /// `decision_details`, of one file only: a decision of another file is
    /// skipped before its vectors and conditions are decoded.
    #[track_caller]
    pub fn decision_details_in_file(
        &self,
        view: CoverageViewId,
        file: &str,
    ) -> Result<Vec<crate::coverage_report::DecisionResult>, CoverageIndexError> {
        self.readable("decision_details_in_file")?;
        self.decision_details_where(view, Some(file))
    }

    fn decision_details_where(
        &self,
        view: CoverageViewId,
        file: Option<&str>,
    ) -> Result<Vec<crate::coverage_report::DecisionResult>, CoverageIndexError> {
        let metadata = self
            .decision_metadata(view)?
            .into_iter()
            .map(|meta| (meta.id.clone(), meta))
            .collect::<HashMap<_, _>>();
        let descriptor = self.section(SECTION_DECISION_DETAILS);
        let observation_count = self.section(SECTION_DECISION_VECTOR_OBSERVATIONS).count;
        let condition_count = self.section(SECTION_DECISION_CONDITIONS).count;
        let mut decisions = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_DECISION_DETAILS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[1] & !3 != 0 || record[2..4].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("decision detail record"));
            }
            let executed = record[1] & 1 != 0;
            let covered = record[1] & 2 != 0;
            if covered && !executed {
                return Err(CoverageIndexError::InvalidRecord(
                    "covered unexecuted decision",
                ));
            }
            let range = |offset: usize,
                         available: u64,
                         label: &'static str|
             -> Result<std::ops::Range<u64>, CoverageIndexError> {
                let start = get_u64(record, offset);
                let count = get_u64(record, offset + 8);
                let end = start
                    .checked_add(count)
                    .ok_or(CoverageIndexError::InvalidRecord(label))?;
                if end > available {
                    return Err(CoverageIndexError::InvalidRecord(label));
                }
                Ok(start..end)
            };
            if let Some(file) = file
                && metadata
                    .get(&self.string(get_u32(record, 4))?)
                    .is_some_and(|meta| meta.file != file)
            {
                continue;
            }
            let observations = range(32, observation_count, "decision observation range")?
                .map(|index| self.decision_vector_observation(index))
                .collect::<Result<Vec<_>, _>>()?;
            let conditions = range(48, condition_count, "decision condition range")?
                .map(|index| self.decision_condition(index))
                .collect::<Result<Vec<_>, _>>()?;
            let id = self.string(get_u32(record, 4))?;
            let meta = metadata
                .get(&id)
                .cloned()
                .ok_or(CoverageIndexError::InvalidRecord(
                    "missing decision metadata",
                ))?;
            if conditions.len() != meta.conditions.len()
                || conditions.iter().enumerate().any(|(index, condition)| {
                    condition.index != index || condition.source != meta.conditions[index]
                })
            {
                return Err(CoverageIndexError::InvalidRecord(
                    "decision condition denominator",
                ));
            }
            decisions.push(crate::coverage_report::DecisionResult {
                meta,
                executed,
                covered,
                vectors: observations
                    .iter()
                    .map(|observation| observation.vector.clone())
                    .collect(),
                vector_observations: observations,
                conditions,
                tests: self.relation_ids(get_u64(record, 16), get_u64(record, 24))?,
                confidence: self.confidence(get_u64(record, 8))?,
            });
        }
        Ok(decisions)
    }

    #[track_caller]
    pub fn phase_summaries(
        &self,
        view: CoverageViewId,
    ) -> Result<Vec<IndexedPhaseSummary>, CoverageIndexError> {
        self.readable("phase_summaries")?;
        let descriptor = self.section(SECTION_PHASE_SUMMARIES);
        let mut phases = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_PHASE_SUMMARIES, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[1..4].iter().any(|byte| *byte != 0)
                || record[48..].iter().any(|byte| *byte != 0)
            {
                return Err(CoverageIndexError::InvalidRecord("phase summary record"));
            }
            phases.push(IndexedPhaseSummary {
                id: self.string(get_u32(record, 4))?,
                kind: self.string(get_u32(record, 8))?,
                operation: self.string(get_u32(record, 12))?,
                source: self.optional_string(get_u32(record, 16))?,
                test: self.string(get_u32(record, 20))?,
                status: self.optional_string(get_u32(record, 24))?,
                caused_by_phase_id: self.optional_string(get_u32(record, 28))?,
                lines: get_usize(record, 32),
                decisions: get_usize(record, 40),
            });
        }
        Ok(phases)
    }

    #[track_caller]
    pub fn anchors(
        &self,
        view: CoverageViewId,
        file: &str,
        line: usize,
    ) -> Result<Vec<IndexedAnchor>, CoverageIndexError> {
        self.readable("anchors")?;
        let descriptor = self.section(SECTION_ANCHORS);
        let mut anchors = Vec::new();
        for index in 0..descriptor.count {
            let record = self.index.record(SECTION_ANCHORS, index)?;
            if CoverageViewId::try_from(record[0])? != view {
                continue;
            }
            if record[3] != 0 || record[12..16].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("anchor record"));
            }
            let record_file = self.string(get_u32(record, 8))?;
            let record_line = get_usize(record, 16);
            if record_file != file || record_line != line {
                continue;
            }
            let total = get_usize(record, 32);
            let covered_conditions = get_usize(record, 40);
            let counted = total != 0 || covered_conditions != 0;
            let (kind, conditions, covered_conditions) = match record[1] {
                0 => {
                    if total == 0 || covered_conditions > total {
                        return Err(CoverageIndexError::InvalidRecord(
                            "decision anchor conditions",
                        ));
                    }
                    ("decision", Some(total), Some(covered_conditions))
                }
                1 => ("branch", None, None),
                2 => ("statement", None, None),
                3 => ("function", None, None),
                _ => return Err(CoverageIndexError::InvalidRecord("anchor kind")),
            };
            if kind != "decision" && counted {
                return Err(CoverageIndexError::InvalidRecord("anchor conditions"));
            }
            anchors.push(IndexedAnchor {
                kind: kind.into(),
                id: self.string(get_u32(record, 4))?,
                file: record_file,
                line: record_line,
                column: get_usize(record, 24),
                covered: bool_field(record[2])?,
                conditions,
                covered_conditions,
                tests: self.relation_strings(get_u64(record, 48), get_u64(record, 56))?,
            });
        }
        anchors.sort_by_key(|anchor| anchor.column);
        Ok(anchors)
    }
}

fn bool_field(value: u8) -> Result<bool, CoverageIndexError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(CoverageIndexError::InvalidRecord("boolean")),
    }
}

fn decode_summary(
    record: &[u8],
    flags_offset: usize,
    base: usize,
) -> Result<CoverageSummary, CoverageIndexError> {
    let number = |offset: usize| get_usize(record, offset);
    let count = |offset: usize| -> Result<CoverageCount, CoverageIndexError> {
        let covered = number(offset);
        let total = number(offset + 8);
        if covered > total {
            return Err(CoverageIndexError::InvalidRecord("covered exceeds total"));
        }
        Ok(CoverageCount {
            covered,
            total,
            percentage: percentage(covered, total),
        })
    };
    let decisions = number(base);
    let executed_decisions = number(base + 8);
    let covered_decisions = number(base + 16);
    let conditions = number(base + 24);
    let covered_conditions = number(base + 32);
    if covered_decisions > executed_decisions
        || executed_decisions > decisions
        || covered_conditions > conditions
    {
        return Err(CoverageIndexError::InvalidRecord("summary count ordering"));
    }
    Ok(CoverageSummary {
        unmeasured_obligations: None,
        exact_fraction_pct: None,
        decisions,
        executed_decisions,
        covered_decisions,
        conditions,
        covered_conditions,
        condition_coverage_pct: percentage(covered_conditions, conditions),
        lines: count(base + 40)?,
        statements: count(base + 56)?,
        functions: count(base + 72)?,
        branches: count(base + 88)?,
        decision_outcomes: count(base + 104)?,
        condition_outcomes: count(base + 120)?,
        value_selections: count(base + 136)?,
        coverage_complete: bool_field(record[flags_offset])?,
        completeness_blocked: match record[flags_offset + 1] {
            0 => None,
            1 => Some(false),
            2 => Some(true),
            _ => return Err(CoverageIndexError::InvalidRecord("optional boolean")),
        },
    })
}

fn percentage(covered: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        ((covered as f64 / total as f64) * 10_000.0).round() / 100.0
    }
}

/// How far a run's tests got toward killing a mutant, by weak mutation
/// (`docs/design/mutants.md`). Strong statuses are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MutantStatus {
    NotReached,
    NotInfected,
    Infected,
    Unknown,
    /// No input can make it differ, by a static rule: decided before reach
    /// and infection, and left out of both weak scores.
    Equivalent,
}

impl MutantStatus {
    pub const ALL: [Self; 5] = [
        Self::NotReached,
        Self::NotInfected,
        Self::Infected,
        Self::Unknown,
        Self::Equivalent,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::NotReached => "not-reached",
            Self::NotInfected => "not-infected",
            Self::Infected => "infected",
            Self::Unknown => "unknown",
            Self::Equivalent => "equivalent",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.name() == name)
    }

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Result<Self, CoverageIndexError> {
        Self::ALL
            .get(usize::from(code))
            .copied()
            .ok_or(CoverageIndexError::InvalidRecord("mutant status"))
    }
}

/// Why the input that would make a mutant differ is practically out of a
/// test's reach. A hint: it changes no status or score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Untestable {
    /// A boundary comparison of what reads the clock: equal only on one
    /// exact millisecond.
    Clock,
    /// A boundary comparison of what reads `Math.random()`.
    Random,
}

impl Untestable {
    pub fn name(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::Random => "random",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::Clock, Self::Random]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    fn code(kind: Option<Self>) -> u8 {
        match kind {
            None => 0,
            Some(Self::Clock) => 1,
            Some(Self::Random) => 2,
        }
    }

    fn from_code(code: u8) -> Result<Option<Self>, CoverageIndexError> {
        match code {
            0 => Ok(None),
            1 => Ok(Some(Self::Clock)),
            2 => Ok(Some(Self::Random)),
            _ => Err(CoverageIndexError::InvalidRecord("mutant untestable")),
        }
    }
}

/// One mutant and its weak-mutation verdict, as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedMutant {
    pub file: String,
    /// 1-based line and 1-based UTF-16 column, as StrykerJS reports them.
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub mutator: String,
    /// What names the mutant within its span and mutator (`<=`, `false`).
    pub descriptor: String,
    /// The mutated code on one line, shortened.
    pub original: String,
    /// The code with the mutant in place, on one line, shortened; the
    /// descriptor where it is not simply written.
    pub replacement: String,
    /// The part of `original` the mutant changes and what replaces it,
    /// without the start and end they share, where it is one part.
    pub changed: Option<(String, String)>,
    pub status: MutantStatus,
    /// An infection that is only that the code around it ran.
    pub proxy: bool,
    /// A stable reason code, and the sentence that says why. An equivalent
    /// mutant's code is its rule's.
    pub code: String,
    pub reason: String,
    /// Why the input that would make it differ is out of a test's reach.
    pub untestable: Option<(Untestable, String)>,
    /// All it can change is what a logging call is given
    /// (`mutant_list::CandidateMutant::log_only`).
    pub log_only: bool,
}

impl IndexedMutant {
    /// `file:startLine:startCol-endLine:endCol:Mutator:descriptor`.
    pub fn id(&self) -> String {
        format!(
            "{}:{}:{}-{}:{}:{}:{}",
            self.file,
            self.start.0,
            self.start.1,
            self.end.0,
            self.end.1,
            self.mutator,
            self.descriptor
        )
    }
}

/// Each mutant of a run with its verdict, from the tests of one view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MutationResults {
    /// `stryker-js@10.1.1`.
    pub mutant_set: String,
    /// Grouped by file, in order of position within each.
    pub mutants: Vec<IndexedMutant>,
}

/// A file's mutants by status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct MutantCounts {
    pub not_reached: usize,
    pub not_infected: usize,
    pub infected: usize,
    pub unknown: usize,
    pub equivalent: usize,
}

impl MutantCounts {
    pub fn add(&mut self, status: MutantStatus) {
        *self.slot(status) += 1;
    }

    fn slot(&mut self, status: MutantStatus) -> &mut usize {
        match status {
            MutantStatus::NotReached => &mut self.not_reached,
            MutantStatus::NotInfected => &mut self.not_infected,
            MutantStatus::Infected => &mut self.infected,
            MutantStatus::Unknown => &mut self.unknown,
            MutantStatus::Equivalent => &mut self.equivalent,
        }
    }

    pub fn of(&self, status: MutantStatus) -> usize {
        match status {
            MutantStatus::NotReached => self.not_reached,
            MutantStatus::NotInfected => self.not_infected,
            MutantStatus::Infected => self.infected,
            MutantStatus::Unknown => self.unknown,
            MutantStatus::Equivalent => self.equivalent,
        }
    }

    pub fn total(&self) -> usize {
        self.not_reached + self.not_infected + self.infected + self.unknown + self.equivalent
    }

    pub fn merge(&mut self, other: &Self) {
        MutantStatus::ALL
            .into_iter()
            .for_each(|status| *self.slot(status) += other.of(status));
    }
}

/// One file of the run's mutants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFileMutation {
    pub file: String,
    pub counts: MutantCounts,
    /// Of its not-infected mutants, those at a clock or random boundary.
    pub untestable: usize,
    /// The file's mutants are records `first..first + count`.
    first: u64,
    count: u64,
}

/// What the index holds of a run's mutants: `None` when the run did not
/// list them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedMutation {
    pub mutant_set: String,
    pub files: Vec<IndexedFileMutation>,
}

/// Text the mutation sections refer to, each distinct string once.
#[derive(Default)]
struct MutantText {
    bytes: Vec<u8>,
    known: HashMap<String, (u32, u32)>,
}

impl MutantText {
    /// Offsets and lengths are stored in 32 bits, as `usize_u32`'s are: no
    /// run lists four gigabytes of mutant text.
    fn put(&mut self, record: &mut [u8], offset: usize, text: &str) {
        let (at, length) = match self.known.get(text) {
            Some(known) => *known,
            None => {
                let at = usize_u32(self.bytes.len());
                let length = usize_u32(text.len());
                self.bytes.extend_from_slice(text.as_bytes());
                self.known.insert(text.to_owned(), (at, length));
                (at, length)
            }
        };
        put_u32(record, offset, at);
        put_u32(record, offset + 4, length);
    }
}

/// The sections of a run's mutants: present and empty for a run that did
/// not list them, so every index has them.
pub(crate) fn mutation_sections(
    results: Option<&MutationResults>,
) -> Result<Vec<QueryIndexSection>, CoverageIndexError> {
    let mut text = MutantText::default();
    let mut run = [0_u8; MUTATION_RECORD_SIZE];
    let mut files = Vec::new();
    let mut mutants = Vec::new();
    if let Some(results) = results {
        run[0] = 1;
        text.put(&mut run, 8, &results.mutant_set);
        let mut file_numbers = HashMap::<&str, usize>::new();
        let mut file_records = Vec::<([u8; MUTATION_FILE_RECORD_SIZE], MutantCounts, usize)>::new();
        for (index, mutant) in results.mutants.iter().enumerate() {
            let number = match file_numbers.get(mutant.file.as_str()) {
                Some(number) if *number + 1 == file_records.len() => *number,
                Some(_) => {
                    return Err(CoverageIndexError::InvalidRecord(
                        "a file's mutants are not together",
                    ));
                }
                None => {
                    let mut record = [0_u8; MUTATION_FILE_RECORD_SIZE];
                    text.put(&mut record, 0, &mutant.file);
                    put_u32(&mut record, 24, usize_u32(index));
                    file_numbers.insert(&mutant.file, file_records.len());
                    file_records.push((record, MutantCounts::default(), 0));
                    file_records.len() - 1
                }
            };
            file_records[number].1.add(mutant.status);
            if mutant.status == MutantStatus::NotInfected && mutant.untestable.is_some() {
                file_records[number].2 += 1;
            }
            let mut record = [0_u8; MUTANT_RECORD_SIZE];
            record[0] = mutant.status.code();
            record[1] = u8::from(mutant.proxy);
            record[2] = Untestable::code(mutant.untestable.as_ref().map(|(kind, _)| *kind));
            record[3] = u8::from(mutant.changed.is_some());
            // Indexes written before it have 0 here: not log-only.
            record[96] = u8::from(mutant.log_only);
            put_u32(&mut record, 4, usize_u32(number));
            put_u32(&mut record, 8, mutant.start.0);
            put_u32(&mut record, 12, mutant.start.1);
            put_u32(&mut record, 16, mutant.end.0);
            put_u32(&mut record, 20, mutant.end.1);
            for (offset, value) in [
                (24, &mutant.mutator),
                (32, &mutant.descriptor),
                (40, &mutant.original),
                (48, &mutant.replacement),
                (56, &mutant.code),
                (64, &mutant.reason),
            ] {
                text.put(&mut record, offset, value);
            }
            if let Some((_, reason)) = &mutant.untestable {
                text.put(&mut record, 72, reason);
            }
            if let Some((from, to)) = &mutant.changed {
                text.put(&mut record, 80, from);
                text.put(&mut record, 88, to);
            }
            mutants.extend_from_slice(&record);
        }
        for (mut record, counts, untestable) in file_records {
            put_u32(&mut record, 8, usize_u32(counts.not_reached));
            put_u32(&mut record, 12, usize_u32(counts.not_infected));
            put_u32(&mut record, 16, usize_u32(counts.infected));
            put_u32(&mut record, 20, usize_u32(counts.unknown));
            put_u32(&mut record, 28, usize_u32(counts.total()));
            put_u32(&mut record, 32, usize_u32(counts.equivalent));
            put_u32(&mut record, 36, usize_u32(untestable));
            files.extend_from_slice(&record);
        }
    }
    Ok(vec![
        QueryIndexSection {
            kind: SECTION_MUTATION,
            record_size: MUTATION_RECORD_SIZE as u32,
            count: 1,
            bytes: run.to_vec(),
        },
        QueryIndexSection {
            kind: SECTION_MUTATION_FILES,
            record_size: MUTATION_FILE_RECORD_SIZE as u32,
            count: usize_u64(files.len() / MUTATION_FILE_RECORD_SIZE),
            bytes: files,
        },
        QueryIndexSection {
            kind: SECTION_MUTANTS,
            record_size: MUTANT_RECORD_SIZE as u32,
            count: usize_u64(mutants.len() / MUTANT_RECORD_SIZE),
            bytes: mutants,
        },
        QueryIndexSection {
            kind: SECTION_MUTANT_TEXT,
            record_size: 1,
            count: usize_u64(text.bytes.len()),
            bytes: text.bytes,
        },
    ])
}

impl CoverageIndex<'_> {
    fn mutant_text(&self, record: &[u8], offset: usize) -> Result<String, CoverageIndexError> {
        let value = self.index.bytes(
            SECTION_MUTANT_TEXT,
            u64::from(get_u32(record, offset)),
            u64::from(get_u32(record, offset + 4)),
        )?;
        std::str::from_utf8(value)
            .map(str::to_owned)
            .map_err(|_| CoverageIndexError::InvalidUtf8)
    }

    /// The run's mutants file by file, or `None` when the run did not list
    /// them.
    #[track_caller]
    pub fn mutation(&self) -> Result<Option<IndexedMutation>, CoverageIndexError> {
        self.readable("mutation")?;
        if self.section(SECTION_MUTATION).count != 1 {
            return Err(CoverageIndexError::InvalidRecord("mutation record count"));
        }
        let run = self.index.record(SECTION_MUTATION, 0)?;
        if run[1..8].iter().any(|byte| *byte != 0) {
            return Err(CoverageIndexError::InvalidRecord("mutation reserved bytes"));
        }
        match run[0] {
            0 => return Ok(None),
            1 => {}
            _ => return Err(CoverageIndexError::InvalidRecord("mutation presence")),
        }
        let mutant_set = self.mutant_text(run, 8)?;
        let mutants = self.section(SECTION_MUTANTS).count;
        let mut files = Vec::new();
        let mut next = 0;
        for index in 0..self.section(SECTION_MUTATION_FILES).count {
            let record = self.index.record(SECTION_MUTATION_FILES, index)?;
            let counts = MutantCounts {
                not_reached: get_u32(record, 8) as usize,
                not_infected: get_u32(record, 12) as usize,
                infected: get_u32(record, 16) as usize,
                unknown: get_u32(record, 20) as usize,
                equivalent: get_u32(record, 32) as usize,
            };
            let untestable = get_u32(record, 36) as usize;
            let first = u64::from(get_u32(record, 24));
            let count = u64::from(get_u32(record, 28));
            if first != next
                || count != counts.total() as u64
                || untestable > counts.not_infected
                || first + count > mutants
            {
                return Err(CoverageIndexError::InvalidRecord("mutation file range"));
            }
            next = first + count;
            files.push(IndexedFileMutation {
                file: self.mutant_text(record, 0)?,
                counts,
                untestable,
                first,
                count,
            });
        }
        if next != mutants {
            return Err(CoverageIndexError::InvalidRecord("mutation file range"));
        }
        Ok(Some(IndexedMutation { mutant_set, files }))
    }

    /// The mutants of one file of [`Self::mutation`], in order of position.
    #[track_caller]
    pub fn mutants_of(
        &self,
        file: &IndexedFileMutation,
    ) -> Result<Vec<IndexedMutant>, CoverageIndexError> {
        self.readable("mutants_of")?;
        let mut mutants = Vec::with_capacity(file.count as usize);
        for index in file.first..file.first + file.count {
            let record = self.index.record(SECTION_MUTANTS, index)?;
            if record[97..].iter().any(|byte| *byte != 0) {
                return Err(CoverageIndexError::InvalidRecord("mutant reserved bytes"));
            }
            let untestable = match Untestable::from_code(record[2])? {
                Some(kind) => Some((kind, self.mutant_text(record, 72)?)),
                None => None,
            };
            let changed = match record[3] {
                0 => None,
                1 => Some((self.mutant_text(record, 80)?, self.mutant_text(record, 88)?)),
                _ => return Err(CoverageIndexError::InvalidRecord("mutant changed")),
            };
            mutants.push(IndexedMutant {
                file: file.file.clone(),
                start: (get_u32(record, 8), get_u32(record, 12)),
                end: (get_u32(record, 16), get_u32(record, 20)),
                mutator: self.mutant_text(record, 24)?,
                descriptor: self.mutant_text(record, 32)?,
                original: self.mutant_text(record, 40)?,
                replacement: self.mutant_text(record, 48)?,
                changed,
                status: MutantStatus::from_code(record[0])?,
                proxy: bool_field(record[1])?,
                code: self.mutant_text(record, 56)?,
                reason: self.mutant_text(record, 64)?,
                untestable,
                log_only: bool_field(record[96])?,
            });
        }
        Ok(mutants)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::{
        coverage_analysis::{McdcVector, PointKind},
        coverage_report::{
            CoverageManifest, CoverageReportRequest, DecisionMeta, ExitCodeInput, PointMeta,
            RawTestResult, RuntimeSnapshot, TestProvenance, analyze_coverage_results,
        },
        query_index::{QueryIndexIdentity, write_query_index},
    };

    use super::*;

    static ROOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn root() -> crate::test_directory::TestDirectory {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-coverage-index-{}-{nonce}-{}",
            std::process::id(),
            ROOT_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        crate::test_directory::TestDirectory::adopt(root)
    }

    fn identity() -> QueryIndexIdentity {
        QueryIndexIdentity {
            evidence_sha256: [1; 32],
            evidence_bytes: 100,
            analysis_sha256: [2; 32],
            producer_sha256: [3; 32],
            archive_schema_version: 2,
        }
    }

    fn report() -> CoverageReport {
        report_with_phases(Vec::new())
    }

    /// A run's mutants, as the index keeps them: each file's together, its
    /// counts by status, every text field, and a run that listed none.
    #[test]
    fn mutation_sections_round_trip() {
        let mutant = |file: &str, line: u32, status: MutantStatus, proxy: bool| IndexedMutant {
            log_only: false,
            file: file.into(),
            start: (line, 3),
            end: (line, 9),
            mutator: "EqualityOperator".into(),
            descriptor: "<=".into(),
            original: "a < b".into(),
            replacement: "a <= b".into(),
            changed: None,
            status,
            proxy,
            code: format!("code-{line}"),
            reason: format!("the reason on line {line} — ünïcode"),
            untestable: None,
        };
        let mutants = vec![
            IndexedMutant {
                changed: Some(("<".into(), "<=".into())),
                untestable: Some((Untestable::Clock, "reads the clock".into())),
                ..mutant("src/a.js", 1, MutantStatus::NotInfected, false)
            },
            mutant("src/a.js", 2, MutantStatus::Infected, true),
            IndexedMutant {
                untestable: Some((Untestable::Random, "reads Math.random()".into())),
                ..mutant("src/a.js", 3, MutantStatus::NotInfected, false)
            },
            mutant("src/b.js", 7, MutantStatus::NotReached, false),
            // All it changes is a log line.
            IndexedMutant {
                log_only: true,
                ..mutant("src/b.js", 8, MutantStatus::Unknown, false)
            },
            IndexedMutant {
                changed: Some((".slice(0, n)".into(), String::new())),
                ..mutant("src/b.js", 9, MutantStatus::Infected, false)
            },
            mutant("src/b.js", 10, MutantStatus::Equivalent, false),
        ];
        let mut report = report();
        report.mutation = Some(MutationResults {
            mutant_set: "stryker-js@10.1.1".into(),
            mutants: mutants.clone(),
        });
        let root = root();
        let path = root.join("query-index.v1.bin");
        write_query_index(
            &coverage_index_sections(&report).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        container.verify_all().unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        let mutation = index.mutation().unwrap().unwrap();
        assert_eq!(mutation.mutant_set, "stryker-js@10.1.1");
        assert_eq!(
            mutation
                .files
                .iter()
                .map(|file| (file.file.as_str(), file.counts.clone(), file.untestable))
                .collect::<Vec<_>>(),
            [
                (
                    "src/a.js",
                    MutantCounts {
                        not_infected: 2,
                        infected: 1,
                        ..MutantCounts::default()
                    },
                    2
                ),
                (
                    "src/b.js",
                    MutantCounts {
                        not_reached: 1,
                        infected: 1,
                        unknown: 1,
                        equivalent: 1,
                        ..MutantCounts::default()
                    },
                    0
                ),
            ]
        );
        let read = mutation
            .files
            .iter()
            .flat_map(|file| index.mutants_of(file).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(read, mutants);
        assert_eq!(read[0].id(), "src/a.js:1:3-1:9:EqualityOperator:<=");

        // A file's mutants apart are refused, not misfiled.
        let mut scattered = mutants.clone();
        scattered.swap(2, 3);
        assert!(matches!(
            mutation_sections(Some(&MutationResults {
                mutant_set: "stryker-js@10.1.1".into(),
                mutants: scattered,
            })),
            Err(CoverageIndexError::InvalidRecord(_))
        ));

        // A run that listed none has the sections, empty.
        let path = root.join("none.bin");
        write_query_index(
            &coverage_index_sections(&self::report()).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        assert_eq!(index.mutation().unwrap(), None);
        fs::remove_dir_all(root).unwrap();
    }

    /// The test report with one mutant that names every text a mutant
    /// record can: a changed span and a clock boundary.
    fn mutated_report() -> CoverageReport {
        let mut report = report();
        report.mutation = Some(MutationResults {
            mutant_set: "stryker-js@10.1.1".into(),
            mutants: vec![IndexedMutant {
                log_only: true,
                file: "src/a.js".into(),
                start: (1, 3),
                end: (1, 9),
                mutator: "EqualityOperator".into(),
                descriptor: "<=".into(),
                original: "a < b".into(),
                replacement: "a <= b".into(),
                changed: Some(("<".into(), "<=".into())),
                status: MutantStatus::NotInfected,
                proxy: false,
                code: "operands-never-equal".into(),
                reason: "the operands were never equal".into(),
                untestable: Some((Untestable::Clock, "reads the clock".into())),
            }],
        });
        report
    }

    /// Whatever a run's mutation records say against each other, or of text
    /// the index does not hold, is refused by the reader that reads it, by
    /// what it is; so is a page of them damaged on disk.
    #[test]
    fn mutation_records_that_do_not_agree_are_refused_by_what_they_say() {
        let report = mutated_report();
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_of(&report, edit);
            let index = CoverageIndex::new(&container).unwrap();
            match index.mutation() {
                Ok(Some(mutation)) => match index.mutants_of(&mutation.files[0]) {
                    Ok(mutants) => format!("accepted {}", mutants.len()),
                    Err(error) => format!("{error:?}"),
                },
                Ok(None) => "none".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(read(&|_| {}), "accepted 1");
        let set = |kind: u32, size: usize, at: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| patch(s, kind, 0, size, at, &bytes))
        };
        let file = |at: usize, value: u32| {
            set(
                SECTION_MUTATION_FILES,
                MUTATION_FILE_RECORD_SIZE,
                at,
                value.to_le_bytes().to_vec(),
            )
        };
        let mutant =
            |at: usize, bytes: Vec<u8>| set(SECTION_MUTANTS, MUTANT_RECORD_SIZE, at, bytes);
        // A text whose length runs past the text the index holds.
        let past = |at: usize| mutant(at + 4, u32::MAX.to_le_bytes().to_vec());
        let cases: Vec<(&str, Edit)> = vec![
            // Text that is not UTF-8.
            ("InvalidUtf8", set(SECTION_MUTANT_TEXT, 1, 0, vec![0xff])),
            (
                "mutation record count",
                Box::new(|s: &mut Vec<QueryIndexSection>| {
                    duplicate(s, SECTION_MUTATION, 0, MUTATION_RECORD_SIZE);
                }),
            ),
            // The file's first mutant, its count, its untestable mutants and
            // its end, each in turn out of line.
            ("mutation file range", file(24, 1)),
            ("mutation file range", file(28, 2)),
            ("mutation file range", file(36, 2)),
            (
                "mutation file range",
                Box::new(|s: &mut Vec<QueryIndexSection>| {
                    for at in [16, 28] {
                        let size = MUTATION_FILE_RECORD_SIZE;
                        let value = u64_at(s, SECTION_MUTATION_FILES, 0, size, at) as u32;
                        patch(
                            s,
                            SECTION_MUTATION_FILES,
                            0,
                            size,
                            at,
                            &(value + 1).to_le_bytes(),
                        );
                    }
                }),
            ),
            // A mutant no file's range holds.
            (
                "mutation file range",
                Box::new(|s: &mut Vec<QueryIndexSection>| {
                    duplicate(s, SECTION_MUTANTS, 0, MUTANT_RECORD_SIZE);
                }),
            ),
            ("OutOfBounds", file(4, u32::MAX)),
            ("mutant reserved bytes", mutant(97, vec![1])),
            ("boolean", mutant(96, vec![2])),
            ("mutant untestable", mutant(2, vec![3])),
            ("mutant changed", mutant(3, vec![2])),
            ("mutant status", mutant(0, vec![200])),
            ("boolean", mutant(1, vec![2])),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
        for text in [72, 80, 88, 24, 32, 40, 48, 56, 64] {
            let got = read(past(text).as_ref());
            assert!(got.contains("OutOfBounds"), "{text}: {got}");
        }

        // A page damaged on disk, of each mutation section in turn.
        let (root, container) = index_of(&report, &|_| {});
        let index = CoverageIndex::new(&container).unwrap();
        let file = index.mutation().unwrap().unwrap().files.remove(0);
        // A test fault fails each reader where it starts.
        assert!(crate::fault::during("coverage-index-read", || index.mutation()).is_err());
        assert!(crate::fault::during("coverage-index-read", || index.mutants_of(&file)).is_err());
        // A file of no mutants reads none of them.
        let none = IndexedFileMutation {
            count: 0,
            counts: MutantCounts::default(),
            ..file.clone()
        };
        assert_eq!(index.mutants_of(&none).unwrap(), []);
        let descriptors = [
            SECTION_MUTATION,
            SECTION_MUTATION_FILES,
            SECTION_MUTANTS,
            SECTION_MUTANT_TEXT,
        ]
        .map(|kind| container.descriptor(kind).unwrap());
        drop(container);
        let path = root.join("query-index.v1.bin");
        let pristine = fs::read(&path).unwrap();
        for descriptor in descriptors {
            let mut bytes = pristine.clone();
            bytes[descriptor.offset as usize] ^= 0xff;
            fs::write(&path, &bytes).unwrap();
            let container = QueryIndex::open(&path, &identity()).unwrap();
            let index = CoverageIndex::new(&container).unwrap();
            let refused = match descriptor.kind {
                SECTION_MUTANTS => index.mutants_of(&file).map(|_| ()),
                _ => index.mutation().map(|_| ()),
            };
            assert!(
                matches!(
                    refused,
                    Err(CoverageIndexError::Container(
                        QueryIndexError::CorruptPage { .. }
                    ))
                ),
                "{}: {refused:?}",
                descriptor.kind
            );
        }
    }

    /// A run that listed no mutant still has its mutant set, with no file;
    /// one whose files' mutants are apart builds no index.
    #[test]
    fn a_run_of_no_mutants_keeps_its_set_and_one_of_scattered_mutants_builds_none() {
        let mut report = report();
        report.mutation = Some(MutationResults {
            mutant_set: "stryker-js@10.1.1".into(),
            mutants: Vec::new(),
        });
        let (_root, container) = index_of(&report, &|_| {});
        let mutation = CoverageIndex::new(&container)
            .unwrap()
            .mutation()
            .unwrap()
            .unwrap();
        assert_eq!(mutation.mutant_set, "stryker-js@10.1.1");
        assert!(mutation.files.is_empty());

        let mut scattered = mutated_report();
        let mutation = scattered.mutation.as_mut().unwrap();
        let first = mutation.mutants[0].clone();
        mutation.mutants.push(IndexedMutant {
            file: "src/b.js".into(),
            ..first.clone()
        });
        mutation.mutants.push(first);
        assert!(matches!(
            coverage_index_sections(&scattered),
            Err(CoverageIndexError::InvalidRecord(
                "a file's mutants are not together"
            ))
        ));
    }

    #[test]
    fn untestable_kinds_are_named_and_parsed_by_their_names() {
        for kind in [Untestable::Clock, Untestable::Random] {
            assert_eq!(Untestable::parse(kind.name()), Some(kind));
        }
        assert_eq!(Untestable::Random.name(), "random");
        assert_eq!(Untestable::parse("other"), None);
    }

    /// The test report, its test's attempt holding these phases.
    fn report_with_phases(phases: Vec<crate::coverage_report::CoveragePhase>) -> CoverageReport {
        let decision = DecisionMeta {
            id: "d".into(),
            file: "src/a.js".into(),
            line: 1,
            column: 1,
            source: "a && b".into(),
            conditions: vec!["a".into(), "b".into()],
            kind: "if".into(),
        };
        analyze_coverage_results(&CoverageReportRequest {
            run_id: "run".into(),
            manifest: CoverageManifest {
                metrics: None,
                unmeasured: Vec::new(),
                decisions: vec![decision.clone()],
                points: vec![PointMeta {
                    id: "point".into(),
                    kind: PointKind::Statement,
                    file: "src/a.js".into(),
                    line: 2,
                    column: 3,
                    source: "work();".into(),
                    label: None,
                }],
                branches: Vec::new(),
                limitations: vec![serde_json::json!({
                    "id": "dynamic",
                    "kind": "dynamic-code",
                    "file": "src/a.js",
                    "line": 3,
                    "column": 1,
                    "source": "eval(code)",
                    "reason": "dynamic source"
                })],
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            raw_results: vec![RawTestResult {
                duration_ms: None,
                span: None,
                test_id: Some("test".into()),
                scope: None,
                test: "test".into(),
                test_file: Some("tests/a.js".into()),
                title: None,
                retry: Some(0),
                status: Some("passed".into()),
                expected_status: None,
                flaky: false,
                provenance: TestProvenance {
                    runner: "node:test".into(),
                    kind: "unit".into(),
                    project: None,
                    source: "runner-default".into(),
                    tags: Vec::new(),
                },
                role: "test".into(),
                attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
                phases,
                runtime: vec![RuntimeSnapshot {
                    decisions: vec![crate::coverage_report::DecisionSnapshot {
                        id: decision.id,
                        vectors: vec![McdcVector {
                            values: vec![Some(false), None],
                            outcome: false,
                        }],
                    }],
                    hits: vec!["point".into()],
                    events: Vec::new(),
                    logicals: Vec::new(),
                    ..Default::default()
                }],
                browser: Vec::new(),
                server: Vec::new(),
            }],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(0)),
        })
        .unwrap()
    }

    fn report_attributed(attribution: &str) -> CoverageReport {
        let mut report = report();
        for view in [
            &mut report.view,
            &mut report.filters.passed,
            &mut report.filters.failed,
        ] {
            for test in &mut view.tests {
                test.attribution = attribution.to_owned();
            }
        }
        report
    }

    #[test]
    fn declined_lines_and_points_are_not_reported_as_coverage_gaps() {
        let mut report = report();
        for line in &mut report.view.lines {
            line.measured = false;
            line.covered = false;
            line.tests = IdList::default();
        }
        for point in &mut report.view.points {
            point.measured = false;
            point.covered = false;
            point.tests = IdList::default();
        }
        let selected = Selected::default();
        for filter in [None, Some(&selected)] {
            let (gaps, _) = file_gaps(&report.view, filter);
            let (_, gap) = &gaps[0];
            assert_eq!(gap.uncovered_lines, 0);
            assert_eq!(gap.uncovered_statements, 0);
            assert_eq!(gap.uncovered_functions, 0);
            assert_eq!(gap.uncovered_everywhere[0..3], [0, 0, 0]);
            assert_eq!(gap.measurement_limitations, 1);
        }
        // Actual missed obligations must still appear.
        report.view.lines[0].measured = true;
        report.view.points[0].measured = true;
        let (gaps, _) = file_gaps(&report.view, None);
        assert_eq!(gaps[0].1.uncovered_lines, 1);
        assert_eq!(gaps[0].1.uncovered_statements, 1);
    }

    #[test]
    fn a_test_keeps_the_attribution_it_was_written_with() {
        // Attribution rides in a byte the reader used to refuse outright, so a
        // value that does not survive the trip is not a wrong number on a
        // report -- it is a run that will not open. Only `exact` was ever
        // written by a test, which left the other two arms of both the encoder
        // and the decoder standing on the claim that they matched.
        let root = root();
        for attribution in [
            crate::coverage_report::ATTRIBUTION_EXACT,
            crate::coverage_report::ATTRIBUTION_RUN_WIDE,
            crate::coverage_report::ATTRIBUTION_PARTIAL,
        ] {
            let report = report_attributed(attribution);
            let path = root.join(format!("query-index-{attribution}.v1.bin"));
            write_query_index(
                &coverage_index_sections(&report).unwrap(),
                &identity(),
                &path,
            )
            .unwrap();
            let container = QueryIndex::open(&path, &identity()).unwrap();
            let index = CoverageIndex::new(&container).unwrap();
            let tests = index.test_summaries(CoverageViewId::All).unwrap();
            assert_eq!(tests.len(), 1);
            assert_eq!(
                tests[0].attribution, attribution,
                "written as `{attribution}` and read back as `{}`",
                tests[0].attribution
            );
        }
    }

    #[test]
    fn an_attribution_the_byte_has_no_room_for_is_refused_at_the_write() {
        // Refusing here is what keeps the reserved byte honest: a value nobody
        // taught the encoder must not be written as some neighbouring one and
        // read back as a measurement.
        let error = coverage_index_sections(&report_attributed("probably-exact")).unwrap_err();
        assert!(
            matches!(error, CoverageIndexError::InvalidRecord("test attribution")),
            "{error:?}"
        );
    }

    // The same run is named over and over -- a filtered view repeats the
    // relation of the view it filters, and one list of tests covers many lines
    // of the file they exercise. Storing each naming separately made this the
    // largest section in the container: 61 MB of a 210 MB index.
    #[test]
    fn a_relation_named_twice_is_stored_once() {
        let mut strings = StringTable::default();
        let mut relations = StringRelations::default();
        let run = || ["alpha".to_string(), "beta".to_string(), "gamma".to_string()];

        let first = relations.push(run(), &mut strings);
        let second = relations.push(run(), &mut strings);
        assert_eq!(first, second, "the second naming points at the first run");
        assert_eq!(relations.values.len(), 3, "and nothing was appended for it");

        // A different run still gets its own storage, after the one already
        // there -- readers reach a run only by (offset, count), so the
        // existing pair must keep meaning what it meant.
        let other = relations.push(["alpha".to_string(), "delta".to_string()], &mut strings);
        assert_eq!(other, (3, 2));
        assert_eq!(relations.values.len(), 5);

        // A prefix of a stored run is a different run, and is stored as one
        // rather than aliasing into the middle of another.
        let prefix = relations.push(["alpha".to_string()], &mut strings);
        assert_eq!(prefix, (5, 1));

        // What each pair resolves to is what was pushed.
        let read = |(offset, count): (u64, u64)| {
            relations.values[offset as usize..(offset + count) as usize].to_vec()
        };
        assert_eq!(read(first), read(second));
        assert_eq!(read(first).len(), 3);
        assert_ne!(read(first), read(other));
    }

    #[test]
    fn shared_id_relations_match_text_relations_across_allocations() {
        let mut shared_strings = StringTable::default();
        let mut text_strings = StringTable::default();
        let mut shared_relations = StringRelations::default();
        let mut text_relations = StringRelations::default();
        let original: Vec<Id> = ["", "test::a[1]", "test::a[10]", "unicodé ✓"]
            .into_iter()
            .map(Id::from)
            .collect();
        let copies = original.clone();
        let separate: Vec<Id> = original.iter().map(|id| Id::from(id.as_str())).collect();
        for values in [&original[..], &copies, &separate, &separate[1..], &[]] {
            let list = values.iter().cloned().collect::<IdList>();
            let again = list.clone();
            for list in [&list, &again] {
                assert_eq!(
                    shared_relations.push_ids(list, &mut shared_strings),
                    text_relations.push(values, &mut text_strings),
                );
            }
        }
        // The table owns references to cached allocations even after callers
        // drop theirs, so a later ID cannot reuse an earlier cache address.
        drop(original);
        drop(copies);
        drop(separate);
        for value in ["new", "test::a[1]", ""] {
            let id = Id::from(value);
            assert_eq!(
                shared_strings.intern_shared(&id),
                text_strings.intern(value),
            );
        }
        assert_eq!(shared_relations.values, text_relations.values);
        assert_eq!(shared_strings.strings, text_strings.strings);
    }

    #[test]
    fn projections_share_only_identical_sets_of_tests() {
        let report = report();
        let first = Selected::from_iter(["a".to_owned(), "b".to_owned()]);
        let same = Selected::from_iter(["b".to_owned(), "a".to_owned()]);
        let other = Selected::from_iter(["a".to_owned(), "c".to_owned()]);
        let projections = projected_all(
            &report.view,
            [(&first, false), (&other, true), (&same, true)],
        );
        assert_eq!(projections.len(), 4);
        let whole = projected_all(&report.view, []);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].summary.as_ref(), Some(&report.view.summary));
        assert!(std::rc::Rc::ptr_eq(&projections[1], &projections[3]));
        assert!(projections[3].summary.is_some());
        assert!(!std::rc::Rc::ptr_eq(&projections[0], &projections[1]));
        assert!(!std::rc::Rc::ptr_eq(&projections[1], &projections[2]));
    }

    #[test]
    fn typed_columns_round_trip_all_outcome_views_without_json() {
        let report = report();
        let root = root();
        let path = root.join("query-index.v1.bin");
        write_query_index(
            &coverage_index_sections(&report).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        // A read the test fault fails is refused, not answered.
        assert!(crate::fault::during("coverage-index-read", || index.model()).is_err());
        assert_eq!(
            index.model().unwrap(),
            IndexedCoverageModel {
                schema_version: COVERAGE_MODEL_SCHEMA_VERSION,
                variant: report.view.variant.clone(),
                name: report.view.model.name.clone(),
                completeness_meaning: report.view.model.completeness_meaning.clone(),
                measured: report.view.model.measured.clone(),
                not_measured: report.view.model.not_measured.clone(),
            }
        );
        for (id, view) in [
            (CoverageViewId::All, &report.view),
            (CoverageViewId::Passed, &report.filters.passed),
            (CoverageViewId::Failed, &report.filters.failed),
        ] {
            assert_eq!(index.summary(id).unwrap(), view.summary);
        }
        let gaps = index.file_gaps(CoverageViewId::All, None, None).unwrap();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].file, "src/a.js");
        assert_eq!(gaps[0].missing_mcdc_conditions, 2);
        let projection = index.projection(CoverageViewId::All, None, None).unwrap();
        assert_eq!(projection.summary, report.view.summary);
        assert_eq!(projection.tests, 1);
        assert_eq!(projection.setups, 0);
        assert_eq!(projection.test_outcomes.passed, 1);
        assert!(projection.source_scope.is_none());
        let line = index
            .line(CoverageViewId::All, "src/a.js", 2)
            .unwrap()
            .unwrap();
        assert!(line.covered);
        assert_eq!(line.tests, ["test"]);
        assert_eq!(line.confidence.level, "executed");
        let tests = index.test_summaries(CoverageViewId::All).unwrap();
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0].provenance.runner, "node:test");
        // The decision, and its two outcomes as a branch.
        let anchors = index.anchors(CoverageViewId::All, "src/a.js", 1).unwrap();
        assert_eq!(anchors.len(), 2);
        let decision = anchors
            .iter()
            .filter(|anchor| anchor.kind == "decision")
            .collect::<Vec<_>>();
        assert_eq!(decision.len(), 1);
        assert_eq!(decision[0].conditions, Some(2));
        assert_eq!(decision[0].tests, ["test"]);
        assert!(anchors.iter().any(|anchor| anchor.kind == "branch"));
        let point = index.anchors(CoverageViewId::All, "src/a.js", 2).unwrap();
        assert_eq!(point.len(), 1);
        assert_eq!(point[0].kind, "statement");
        assert_eq!(point[0].tests, ["test"]);
        let details = index.test_details(CoverageViewId::All).unwrap();
        assert_eq!(details.len(), 1);
        assert_eq!(details[0].retries, [0]);
        assert_eq!(details[0].attempts.len(), 1);
        assert_eq!(details[0].hits, ["point"]);
        assert_eq!(details[0].lines.len(), 1);
        assert_eq!(details[0].lines[0].line, 2);
        assert_eq!(details[0].decisions.len(), 1);
        assert_eq!(details[0].decisions[0].vectors.len(), 1);
        assert_eq!(
            details[0].decisions[0].vectors[0].values,
            [Some(false), None]
        );
        let hits = index.hit_metadata(CoverageViewId::All).unwrap();
        // The point, and the decision's two outcomes.
        assert_eq!(hits.len(), 3);
        let hits = hits
            .into_iter()
            .filter(|hit| hit.obligation != "branch")
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "point");
        assert_eq!(hits[0].source, "work();");
        assert_eq!(hits[0].tests, ["test"]);
        let decisions = index.decision_metadata(CoverageViewId::All).unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].conditions, ["a", "b"]);
        assert_eq!(
            index.decision_details(CoverageViewId::All).unwrap(),
            report.view.decisions
        );
        let limitations = index.limitations(CoverageViewId::All).unwrap();
        assert_eq!(limitations.len(), 1);
        assert_eq!(limitations[0].kind, "dynamic-code");
        assert_eq!(limitations[0].line, 3);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn index_preserves_catalogued_unstarted_tests_without_attempts() {
        let report = analyze_coverage_results(&CoverageReportRequest {
            run_id: "run".into(),
            manifest: CoverageManifest {
                metrics: None,
                unmeasured: Vec::new(),
                decisions: Vec::new(),
                points: Vec::new(),
                branches: Vec::new(),
                limitations: Vec::new(),
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            raw_results: vec![RawTestResult {
                duration_ms: None,
                span: None,
                test_id: Some("unstarted".into()),
                scope: None,
                test: "unstarted".into(),
                test_file: Some("tests/a.rs".into()),
                title: None,
                retry: None,
                status: Some("unstarted".into()),
                expected_status: Some("passed".into()),
                flaky: false,
                provenance: TestProvenance {
                    runner: "rust-nextest".into(),
                    kind: "unit".into(),
                    project: None,
                    source: "selected-but-not-started".into(),
                    tags: Vec::new(),
                },
                role: "test".into(),
                attribution: crate::coverage_report::ATTRIBUTION_EXACT.into(),
                phases: Vec::new(),
                runtime: Vec::new(),
                browser: Vec::new(),
                server: Vec::new(),
            }],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(100)),
        })
        .unwrap();
        let root = root();
        let path = root.join("query-index.v1.bin");
        write_query_index(
            &coverage_index_sections(&report).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        let summaries = index.test_summaries(CoverageViewId::All).unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].outcome, "unstarted");
        let details = index.test_details(CoverageViewId::All).unwrap();
        assert!(details[0].retries.is_empty());
        assert!(details[0].attempts.is_empty());
        let projection = index.projection(CoverageViewId::All, None, None).unwrap();
        assert_eq!(projection.tests, 1);
        assert_eq!(projection.test_outcomes.unstarted, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn source_discovery_scope_preserves_python_language() {
        let mut report = report();
        let scope = serde_json::json!({
            "version": 1,
            "mode": "automatic",
            "roots": ["."],
            "entries": [{
                "file": "src/a.py",
                "status": "included",
                "reason": "python source",
                "packageRoot": "."
            }]
        });
        for view in [
            &mut report.view,
            &mut report.filters.passed,
            &mut report.filters.failed,
        ] {
            view.scope = Some(scope.clone());
            view.model.language = "python".into();
            view.model.name = "python-probes-v1".into();
        }
        let root = root();
        let path = root.join("query-index.python.bin");
        write_query_index(
            &coverage_index_sections(&report).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        let projection = index.projection(CoverageViewId::All, None, None).unwrap();
        let source_scope = projection.source_scope.unwrap();
        assert_eq!(source_scope.language, "python");
        assert_eq!(source_scope.model, "python-probes-v1");
        assert_eq!(source_scope.kind, "source-discovery");
        assert_eq!(source_scope.included, 1);
        assert_eq!(index.scope_entries(CoverageViewId::All).unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_scope_entry_carries_a_limitation_of_its_language_s_own_kind() {
        // Go records `loop-without-condition`; with a scope recorded for a Go
        // run, a kind this table did not name refused the whole index:
        // "invalid coverage index: coverage limitation kind".
        let mut report = report();
        let scope = serde_json::json!({
            "version": 1,
            "mode": "automatic",
            "roots": ["."],
            "entries": [{ "file": "mux.go", "status": "included", "reason": "Go application source" }]
        });
        for view in [
            &mut report.view,
            &mut report.filters.passed,
            &mut report.filters.failed,
        ] {
            view.scope = Some(scope.clone());
            view.model.language = "go".into();
            view.limitations = vec![serde_json::json!({
                "id": "go-loop-1",
                "kind": "loop-without-condition",
                "file": "mux.go",
                "line": 4,
                "column": 1,
                "source": "for {",
                "reason": "a loop with no condition has no decision to measure"
            })];
        }
        let root = root();
        let path = root.join("query-index.go.bin");
        write_query_index(
            &coverage_index_sections(&report).unwrap(),
            &identity(),
            &path,
        )
        .unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        let index = CoverageIndex::new(&container).unwrap();
        let entries = index.scope_entries(CoverageViewId::All).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].measurement_limitations, 1);
        assert_eq!(entries[0].limitation_kinds, ["unknown"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// A scope is source discovery's, with its mode; the compiler scope the
    /// old Rust frontend wrote is gone, and one written that way is refused.
    #[test]
    fn a_scope_without_a_mode_is_refused() {
        let mut report = report();
        report.view.scope = Some(serde_json::json!({
            "language": "rust",
            "model": "rust-source-v1",
            "crate": "fixture",
            "measurementComplete": false
        }));
        assert!(matches!(
            coverage_index_sections(&report),
            Err(CoverageIndexError::InvalidRecord("source-scope mode"))
        ));
    }

    /// A scope a frontend wrote wrong is refused, naming what is wrong in it.
    #[test]
    fn each_malformed_scope_is_refused_by_what_it_lacks() {
        let entry = serde_json::json!({"file": "src/a.js", "status": "included", "reason": "r"});
        let scope = |roots: serde_json::Value, entries: serde_json::Value| serde_json::json!({"version": 1, "mode": "automatic", "roots": roots, "entries": entries});
        let without = |field: &str| {
            let mut entry = entry.clone();
            entry.as_object_mut().unwrap().remove(field);
            scope(serde_json::json!(["."]), serde_json::json!([entry]))
        };
        let mut odd_root = entry.clone();
        odd_root["packageRoot"] = serde_json::json!(1);
        for (written, refused) in [
            (serde_json::json!("automatic"), "coverage scope"),
            (
                serde_json::json!({"mode": "automatic", "entries": []}),
                "source-scope roots",
            ),
            (
                scope(serde_json::json!([1]), serde_json::json!([])),
                "source-scope root",
            ),
            (
                serde_json::json!({"mode": "automatic", "roots": ["."]}),
                "source-scope entries",
            ),
            (without("file"), "source-scope file"),
            (without("status"), "source-scope status"),
            (without("reason"), "source-scope reason"),
            (
                scope(serde_json::json!(["."]), serde_json::json!([odd_root])),
                "source-scope package root",
            ),
        ] {
            let mut report = report();
            report.view.scope = Some(written.clone());
            match coverage_index_sections(&report) {
                Err(CoverageIndexError::InvalidRecord(reason)) => {
                    assert_eq!(reason, refused, "{written}");
                }
                other => panic!("{written} was not refused: {:?}", other.map(|_| ())),
            }
        }
    }

    /// A limitation missing a field, or holding the wrong kind of value in
    /// one, is refused; so is an MC/DC vector of a width its decision does
    /// not have.
    #[test]
    fn a_malformed_limitation_or_vector_is_refused() {
        let refused = |edit: &dyn Fn(&mut CoverageReport)| {
            let mut report = report();
            edit(&mut report);
            match coverage_index_sections(&report) {
                Err(CoverageIndexError::InvalidRecord(reason)) => reason,
                other => panic!("not refused: {:?}", other.map(|_| ())),
            }
        };
        for field in ["id", "kind", "file", "source", "reason", "line", "column"] {
            let reason = refused(&|report| {
                report.view.limitations[0]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
            });
            assert_eq!(reason, "coverage limitation", "{field}");
        }
        for field in ["file", "kind", "line"] {
            let reason = refused(&|report| {
                report.view.limitations[0][field] = if field == "line" {
                    serde_json::json!("three")
                } else {
                    serde_json::json!(3)
                };
            });
            assert_eq!(reason, "coverage limitation", "{field}");
        }
        let reason = refused(&|report| {
            report.view.decisions[0].vector_observations[0]
                .vector
                .values
                .push(Some(true));
        });
        assert_eq!(reason, "MC/DC vector width");
    }

    /// A real index with one section's bytes changed, written with digests
    /// that match: what the record readers alone must refuse.
    fn index_with(
        edit: &dyn Fn(&mut Vec<QueryIndexSection>),
    ) -> (crate::test_directory::TestDirectory, QueryIndex) {
        index_of(&report(), edit)
    }

    /// The test report with a source-discovery scope of one included file.
    /// The test report with two phases, the second caused by the first and
    /// each saying all a phase can.
    fn phased_report() -> CoverageReport {
        let phase = |id: &str, caused_by: Option<&str>| crate::coverage_report::CoveragePhase {
            id: id.into(),
            kind: "assertion".into(),
            operation: "equal".into(),
            source: Some("assert.equal(a, b)".into()),
            caused_by_phase_id: caused_by.map(Into::into),
            started_at_ms: 100,
            ended_at_ms: Some(120),
            status: Some("failed".into()),
            error: Some("expected 1".into()),
        };
        report_with_phases(vec![phase("first", None), phase("second", Some("first"))])
    }

    fn scoped_report() -> CoverageReport {
        let mut report = report();
        let scope = serde_json::json!({
            "version": 1,
            "mode": "automatic",
            "roots": ["."],
            "entries": [{"file": "src/a.py", "status": "included", "reason": "python source", "packageRoot": "."}]
        });
        for view in [
            &mut report.view,
            &mut report.filters.passed,
            &mut report.filters.failed,
        ] {
            view.scope = Some(scope.clone());
            view.model.language = "python".into();
            view.model.name = "python-probes-v1".into();
        }
        report
    }

    fn index_of(
        report: &CoverageReport,
        edit: &dyn Fn(&mut Vec<QueryIndexSection>),
    ) -> (crate::test_directory::TestDirectory, QueryIndex) {
        let root = root();
        let path = root.join("query-index.v1.bin");
        let mut sections = coverage_index_sections(report).unwrap();
        edit(&mut sections);
        write_query_index(&sections, &identity(), &path).unwrap();
        let container = QueryIndex::open(&path, &identity()).unwrap();
        (root, container)
    }

    type Edit = Box<dyn Fn(&mut Vec<QueryIndexSection>)>;

    fn patch(
        sections: &mut [QueryIndexSection],
        kind: u32,
        record: usize,
        size: usize,
        at: usize,
        bytes: &[u8],
    ) {
        let section = sections
            .iter_mut()
            .find(|section| section.kind == kind)
            .unwrap();
        let start = record * size + at;
        section.bytes[start..start + bytes.len()].copy_from_slice(bytes);
    }

    fn u64_at(
        sections: &[QueryIndexSection],
        kind: u32,
        record: usize,
        size: usize,
        at: usize,
    ) -> u64 {
        let section = sections
            .iter()
            .find(|section| section.kind == kind)
            .unwrap();
        let start = record * size + at;
        u64::from_le_bytes(section.bytes[start..start + 8].try_into().unwrap())
    }

    #[test]
    fn a_summary_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_VIEW_SUMMARIES, SUMMARY_RECORD_SIZE);
        let all = move |sections: &[QueryIndexSection]| {
            let section = sections
                .iter()
                .find(|section| section.kind == kind)
                .unwrap();
            (0..3)
                .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
                .unwrap()
        };
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_with(edit);
            match CoverageIndex::new(&container)
                .unwrap()
                .summary(CoverageViewId::All)
            {
                Ok(_) => "accepted".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(read(&|_| {}), "accepted");
        let at = |offset: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = all(s);
                patch(s, kind, record, size, offset, &bytes);
            })
        };
        let above = |covered_at: usize, total_at: usize| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = all(s);
                let total = u64_at(s, kind, record, size, total_at);
                patch(
                    s,
                    kind,
                    record,
                    size,
                    covered_at,
                    &(total + 1).to_le_bytes(),
                );
            })
        };
        let cases: Vec<(&str, Edit)> = vec![
            ("summary reserved bytes", at(3, vec![1])),
            ("summary reserved bytes", at(12, vec![1])),
            ("optional boolean", at(2, vec![3])),
            ("covered exceeds total", above(56, 64)),
            ("covered conditions exceed total", above(48, 40)),
            ("decision count ordering", above(32, 24)),
            ("decision count ordering", above(24, 16)),
            (
                "duplicate coverage view",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = (all(s) + 1) % 3;
                    patch(s, kind, record, size, 0, &[CoverageViewId::All as u8]);
                }),
            ),
            (
                "summary view count",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let section = s.iter_mut().find(|section| section.kind == kind).unwrap();
                    section.count = 2;
                    section.bytes.truncate(2 * size);
                }),
            ),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }

    #[test]
    fn a_file_gap_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_FILE_GAPS, FILE_GAP_RECORD_SIZE);
        let first = move |sections: &[QueryIndexSection]| {
            let section = sections
                .iter()
                .find(|section| section.kind == kind)
                .unwrap();
            (0..section.count as usize)
                .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
                .unwrap()
        };
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_with(edit);
            match CoverageIndex::new(&container)
                .unwrap()
                .file_gaps(CoverageViewId::All, None, None)
            {
                Ok(_) => "accepted".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(read(&|_| {}), "accepted");
        let at = |offset: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s);
                patch(s, kind, record, size, offset, &bytes);
            })
        };
        let bump = |offset: usize| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s);
                let value = u64_at(s, kind, record, size, offset);
                patch(s, kind, record, size, offset, &(value + 1).to_le_bytes());
            })
        };
        let cases: Vec<(&str, Edit)> = vec![
            ("file-gap reserved bytes", at(1, vec![1])),
            ("file-gap reserved bytes", at(60, vec![1])),
            ("limitation mask", at(56, 16u32.to_le_bytes().to_vec())),
            // A limitation counted with no kind, or a kind with none counted.
            (
                "limitation count and kinds disagree",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first(s);
                    let count = u64_at(s, kind, record, size, 48);
                    let mask: u32 = if count == 0 { 1 } else { 0 };
                    patch(s, kind, record, size, 56, &mask.to_le_bytes());
                }),
            ),
            ("file-gap score", bump(64)),
        ];
        // More missing than there is, the score kept in step: lines,
        // functions, branches and conditions, each weighed as the score is.
        let more_missing_than_total = |missing: usize, weight: u64, total: usize| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s);
                let was = u64_at(s, kind, record, size, missing);
                let now = u64_at(s, kind, record, size, total) + 1;
                let score = u64_at(s, kind, record, size, 64) + weight * (now - was);
                patch(s, kind, record, size, missing, &now.to_le_bytes());
                patch(s, kind, record, size, 64, &score.to_le_bytes());
            })
        };
        let cases = cases.into_iter().chain([
            ("file-gap totals", more_missing_than_total(8, 1, 160)),
            ("file-gap totals", more_missing_than_total(24, 2, 176)),
            ("file-gap totals", more_missing_than_total(32, 2, 184)),
            ("file-gap totals", more_missing_than_total(40, 3, 192)),
        ]);
        for (said, edit) in cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }

    #[test]
    fn a_projection_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_PROJECTIONS, PROJECTION_RECORD_SIZE);
        // The run-wide projection of the whole view: no kind, no runner.
        let first = move |sections: &[QueryIndexSection]| {
            let section = sections
                .iter()
                .find(|section| section.kind == kind)
                .unwrap();
            (0..section.count as usize)
                .find(|record| {
                    let bytes = &section.bytes[record * size..(record + 1) * size];
                    bytes[0] == CoverageViewId::All as u8
                        && bytes[4..8] == NO_STRING.to_le_bytes()
                        && bytes[8..12] == NO_STRING.to_le_bytes()
                })
                .unwrap()
        };
        let byte = move |sections: &[QueryIndexSection], at: usize| {
            let section = sections
                .iter()
                .find(|section| section.kind == kind)
                .unwrap();
            section.bytes[first(sections) * size + at]
        };
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_with(edit);
            match CoverageIndex::new(&container).unwrap().projection(
                CoverageViewId::All,
                None,
                None,
            ) {
                Ok(_) => "accepted".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(read(&|_| {}), "accepted");
        let set = |pairs: Vec<(usize, Vec<u8>)>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s);
                for (offset, bytes) in &pairs {
                    patch(s, kind, record, size, *offset, bytes);
                }
            })
        };
        let cases: Vec<(&str, Edit)> = vec![
            ("projection reserved bytes", set(vec![(38, vec![1])])),
            ("projection reserved bytes", set(vec![(518, vec![1])])),
            (
                "measurement blocking count",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first(s);
                    let blocking = u64_at(s, kind, record, size, 208);
                    patch(s, kind, record, size, 208, &(blocking + 1).to_le_bytes());
                }),
            ),
            (
                "transport presence flag",
                set(vec![(1, vec![0]), (408, 1u64.to_le_bytes().to_vec())]),
            ),
            ("coverage scope kind", set(vec![(3, vec![3])])),
            // Where a compiler scope kept its unit and completeness.
            ("projection reserved bytes", set(vec![(516, vec![1])])),
            ("projection reserved bytes", set(vec![(517, vec![1])])),
            (
                "projection reserved bytes",
                set(vec![(512, 0u32.to_le_bytes().to_vec())]),
            ),
            // Where an assertion map kept its credited lines and conditions.
            (
                "projection reserved bytes",
                set(vec![(304, 1u64.to_le_bytes().to_vec())]),
            ),
            (
                "projection reserved bytes",
                set(vec![(312, 1u64.to_le_bytes().to_vec())]),
            ),
            (
                "duplicate coverage projection",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first(s);
                    duplicate(s, kind, record, size);
                }),
            ),
            (
                "scope presence flag",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first(s);
                    let flipped = 1 - byte(s, 2);
                    patch(s, kind, record, size, 2, &[flipped]);
                }),
            ),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
        // The scope's own shape, on a run that declared a source-discovery scope.
        let scoped = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_of(&scoped_report(), edit);
            match CoverageIndex::new(&container).unwrap().projection(
                CoverageViewId::All,
                None,
                None,
            ) {
                Ok(projection) => format!(
                    "accepted {:?}",
                    projection.source_scope.map(|scope| scope.kind)
                ),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(scoped(&|_| {}), "accepted Some(\"source-discovery\")");
        assert!(scoped(set(vec![(3, vec![2])]).as_ref()).contains("coverage scope kind"));
        assert!(scoped(set(vec![(2, vec![0])]).as_ref()).contains("scope presence flag"));
        // A string any record may name: the projection's own timestamp.
        let with_string = move |offsets: Vec<usize>, also: Vec<(usize, Vec<u8>)>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s);
                let section = s.iter().find(|section| section.kind == kind).unwrap();
                let at = record * size + 12;
                let string = section.bytes[at..at + 4].to_vec();
                for offset in &offsets {
                    patch(s, kind, record, size, *offset, &string);
                }
                for (offset, bytes) in &also {
                    patch(s, kind, record, size, *offset, bytes);
                }
            })
        };
        let none = NO_STRING.to_le_bytes().to_vec();
        let one = 1u64.to_le_bytes().to_vec();
        // No scope: each scope field set alone is refused.
        for edit in [
            set(vec![(32, 1u32.to_le_bytes().to_vec())]),
            with_string(vec![16], vec![]),
            with_string(vec![504], vec![]),
            with_string(vec![508], vec![]),
            set(vec![(480, one.clone())]),
            set(vec![(488, one.clone())]),
            set(vec![(496, one.clone())]),
        ] {
            let got = read(edit.as_ref());
            assert!(got.contains("absent scope data"), "{got}");
        }
        // A scope missing its language or model is no scope.
        for offset in [504, 508] {
            let got = scoped(set(vec![(offset, none.clone())]).as_ref());
            assert!(got.contains("scope presence flag"), "{offset}: {got}");
        }
        // Source discovery has a mode.
        assert!(
            scoped(set(vec![(16, none.clone())]).as_ref()).contains("source-discovery scope shape")
        );
        // A count of tests with no evidence names its first one, and only then.
        for edit in [set(vec![(472, one.clone()), (20, none.clone())]), {
            with_string(vec![20], vec![(472, 0u64.to_le_bytes().to_vec())])
        }] {
            let got = read(edit.as_ref());
            assert!(got.contains("empty-evidence diagnostic identity"), "{got}");
        }
    }

    #[test]
    fn an_anchor_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_ANCHORS, ANCHOR_RECORD_SIZE);
        // The whole view's first anchor of this kind.
        let first = move |sections: &[QueryIndexSection], anchor_kind: u8| {
            let section = sections
                .iter()
                .find(|section| section.kind == kind)
                .unwrap();
            (0..section.count as usize)
                .find(|record| {
                    let bytes = &section.bytes[record * size..(record + 1) * size];
                    bytes[0] == CoverageViewId::All as u8 && bytes[1] == anchor_kind
                })
                .unwrap()
        };
        // Every line's and decision's anchors, so whichever place the record
        // is at is read.
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_with(edit);
            let index = CoverageIndex::new(&container).unwrap();
            let places = index
                .lines(CoverageViewId::All)
                .unwrap()
                .into_iter()
                .map(|line| (line.file, line.line))
                .chain(
                    index
                        .decision_metadata(CoverageViewId::All)
                        .unwrap()
                        .into_iter()
                        .map(|decision| (decision.file, decision.line)),
                )
                .collect::<Vec<_>>();
            for (file, line) in &places {
                if let Err(error) = index.anchors(CoverageViewId::All, file, *line) {
                    return format!("{error:?}");
                }
            }
            "accepted".to_owned()
        };
        assert_eq!(read(&|_| {}), "accepted");
        let set = move |anchor_kind: u8, pairs: Vec<(usize, Vec<u8>)>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s, anchor_kind);
                for (offset, bytes) in &pairs {
                    patch(s, kind, record, size, *offset, bytes);
                }
            })
        };
        let (zero, one, many) = (
            0u64.to_le_bytes().to_vec(),
            1u64.to_le_bytes().to_vec(),
            99u64.to_le_bytes().to_vec(),
        );
        let cases: Vec<(&str, Edit)> = vec![
            ("anchor record", set(0, vec![(3, vec![1])])),
            ("anchor record", set(0, vec![(12, vec![1])])),
            (
                "decision anchor conditions",
                set(0, vec![(32, zero.clone())]),
            ),
            (
                "decision anchor conditions",
                set(0, vec![(40, many.clone())]),
            ),
            ("anchor kind", set(0, vec![(1, vec![4])])),
            ("anchor conditions", set(2, vec![(32, one.clone())])),
            // A statement claims no covered conditions either.
            ("anchor conditions", set(2, vec![(40, one.clone())])),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }

    /// Phase summaries and decision details keep their reserved bytes zero,
    /// and a decision covered is one executed.
    #[test]
    fn phase_and_decision_records_that_break_one_rule_are_refused() {
        let first_all = |sections: &[QueryIndexSection], kind: u32, size: usize| {
            let section = sections.iter().find(|section| section.kind == kind)?;
            (0..section.count as usize)
                .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
        };
        let phased = report_with_phases(vec![crate::coverage_report::CoveragePhase {
            id: "assertion".into(),
            kind: "assertion".into(),
            operation: "equal".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: 100,
            ended_at_ms: Some(120),
            status: Some("passed".into()),
            error: None,
        }]);
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_of(&phased, edit);
            let index = CoverageIndex::new(&container).unwrap();
            [
                index.phase_summaries(CoverageViewId::All).map(|_| ()),
                index.decision_details(CoverageViewId::All).map(|_| ()),
            ]
            .into_iter()
            .find_map(Result::err)
            .map_or("accepted".to_owned(), |error| format!("{error:?}"))
        };
        assert_eq!(read(&|_| {}), "accepted");
        let set = move |kind: u32, size: usize, at: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first_all(s, kind, size).expect("a record of the whole view");
                patch(s, kind, record, size, at, &bytes);
            })
        };
        let (phases, phase_size) = (SECTION_PHASE_SUMMARIES, PHASE_SUMMARY_RECORD_SIZE);
        let (details, detail_size) = (SECTION_DECISION_DETAILS, DECISION_DETAIL_RECORD_SIZE);
        let has = |kind: u32, size: usize| {
            let sections = coverage_index_sections(&phased).unwrap();
            first_all(&sections, kind, size).is_some()
        };
        let mut cases: Vec<(&str, Edit)> = Vec::new();
        if has(phases, phase_size) {
            cases.push(("phase summary record", set(phases, phase_size, 1, vec![1])));
            cases.push(("phase summary record", set(phases, phase_size, 48, vec![1])));
        }
        if has(details, detail_size) {
            cases.push((
                "decision detail record",
                set(details, detail_size, 1, vec![4]),
            ));
            cases.push((
                "decision detail record",
                set(details, detail_size, 2, vec![1]),
            ));
            cases.push((
                "covered unexecuted decision",
                set(details, detail_size, 1, vec![2]),
            ));
        }
        assert_eq!(cases.len(), 5, "the test report has phases and decisions");
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }

    /// The section of `kind` with its `record`th record written twice.
    fn duplicate(sections: &mut [QueryIndexSection], kind: u32, record: usize, size: usize) {
        let section = sections
            .iter_mut()
            .find(|section| section.kind == kind)
            .unwrap();
        let copy = section.bytes[record * size..(record + 1) * size].to_vec();
        section.bytes.extend_from_slice(&copy);
        section.count += 1;
    }

    /// An index whose sections hold records of another size, a model
    /// written twice, or a line or test written twice is refused, as is a
    /// line whose reserved bytes are set.
    #[test]
    fn records_of_another_size_or_written_twice_are_refused() {
        let refused =
            |edit: Edit, read: &dyn Fn(&CoverageIndex<'_>) -> Result<(), CoverageIndexError>| {
                let (_root, container) = index_with(edit.as_ref());
                match CoverageIndex::new(&container).and_then(|index| read(&index)) {
                    Ok(()) => "accepted".to_owned(),
                    Err(error) => format!("{error:?}"),
                }
            };
        let resize = |kind: u32, record_size: u32| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let section = s.iter_mut().find(|section| section.kind == kind).unwrap();
                section.record_size = record_size;
                section.count = (section.bytes.len() / record_size as usize) as u64;
            })
        };
        let opened = |_: &CoverageIndex<'_>| Ok(());
        assert_eq!(refused(Box::new(|_| {}), &opened), "accepted");
        assert!(refused(resize(SECTION_STRINGS, 1), &opened).contains("\"record size\""));
        assert!(
            refused(resize(SECTION_STRING_RELATIONS, 2), &opened)
                .contains("string-relation record size")
        );
        let model = |index: &CoverageIndex<'_>| index.model().map(|_| ());
        assert_eq!(refused(Box::new(|_| {}), &model), "accepted");
        assert!(
            refused(
                Box::new(|s| duplicate(s, SECTION_COVERAGE_MODEL, 0, COVERAGE_MODEL_RECORD_SIZE)),
                &model
            )
            .contains("coverage model record count")
        );

        // The whole view's first line, read by its place.
        let (kind, size) = (SECTION_LINES, LINE_RECORD_SIZE);
        let first_line = move |s: &[QueryIndexSection]| {
            let section = s.iter().find(|section| section.kind == kind).unwrap();
            (0..section.count as usize)
                .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
                .unwrap()
        };
        // Found in an index left whole: listing the lines of a corrupt one
        // would refuse it before `line` read anything.
        let (file, number) = {
            let (_root, container) = index_with(&|_| {});
            let index = CoverageIndex::new(&container).unwrap();
            let lines = index.lines(CoverageViewId::All).unwrap();
            let first = lines.first().expect("the report has lines");
            (first.file.clone(), first.line)
        };
        let line = |index: &CoverageIndex<'_>| {
            index
                .line(CoverageViewId::All, &file, number)?
                .map(|_| ())
                .ok_or(CoverageIndexError::InvalidRecord("line not found"))
        };
        assert_eq!(refused(Box::new(|_| {}), &line), "accepted");
        let set = move |at: usize| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first_line(s);
                patch(s, kind, record, size, at, &[1]);
            })
        };
        assert!(refused(set(3), &line).contains("\"line record\""));
        assert!(refused(set(56), &line).contains("\"line record\""));
        assert!(
            refused(
                Box::new(move |s| {
                    let record = first_line(s);
                    duplicate(s, kind, record, size);
                }),
                &line
            )
            .contains("duplicate line")
        );

        let details =
            |index: &CoverageIndex<'_>| index.test_details(CoverageViewId::All).map(|_| ());
        assert_eq!(refused(Box::new(|_| {}), &details), "accepted");
        let (kind, size) = (SECTION_TEST_SUMMARIES, TEST_SUMMARY_RECORD_SIZE);
        assert!(
            refused(
                Box::new(move |s| {
                    let section = s.iter().find(|section| section.kind == kind).unwrap();
                    let record = (0..section.count as usize)
                        .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
                        .unwrap();
                    duplicate(s, kind, record, size);
                }),
                &details
            )
            .contains("duplicate test summary")
        );
    }

    /// A limitation must say where it is: one without a file is refused,
    /// not left out of the file it would count against.
    #[test]
    fn a_limitation_without_a_file_is_refused() {
        let mut report = report();
        report.view.limitations = vec![serde_json::json!({
            "id": "dynamic",
            "kind": "dynamic-code",
            "line": 3,
            "column": 1,
            "source": "eval(code)",
            "reason": "dynamic source"
        })];
        assert!(matches!(
            coverage_index_sections(&report),
            Err(CoverageIndexError::InvalidRecord("coverage limitation"))
        ));
    }

    /// The first record of `kind` in the whole view, for the tables below.
    fn first_of(sections: &[QueryIndexSection], kind: u32, size: usize) -> Option<usize> {
        let section = sections.iter().find(|section| section.kind == kind)?;
        (0..section.count as usize).find(|record| {
            let bytes = &section.bytes[record * size..(record + 1) * size];
            bytes[0] == CoverageViewId::All as u8
                && bytes[4..8] == NO_STRING.to_le_bytes()
                && bytes[8..12] == NO_STRING.to_le_bytes()
        })
    }

    #[test]
    fn a_decision_gap_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_DECISION_GAPS, DECISION_GAP_RECORD_SIZE);
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_with(edit);
            let index = CoverageIndex::new(&container).unwrap();
            let files = index.file_gaps(CoverageViewId::All, None, None).unwrap();
            for file in files {
                if let Err(error) = index.decision_gaps(CoverageViewId::All, None, None, &file.file)
                {
                    return format!("{error:?}");
                }
            }
            "accepted".to_owned()
        };
        assert_eq!(read(&|_| {}), "accepted");
        assert!(first_of(&coverage_index_sections(&report()).unwrap(), kind, size).is_some());
        let set = |offset: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first_of(s, kind, size).unwrap();
                patch(s, kind, record, size, offset, &bytes);
            })
        };
        let cases: Vec<(&str, Edit)> = vec![
            ("decision-gap reserved bytes", set(1, vec![1])),
            ("decision-gap reserved bytes", set(28, vec![1])),
            ("decision-gap reserved bytes", set(64, vec![1])),
            (
                "decision condition counts",
                set(48, 0u64.to_le_bytes().to_vec()),
            ),
            (
                "decision condition counts",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first_of(s, kind, size).unwrap();
                    let conditions = u64_at(s, kind, record, size, 48);
                    patch(s, kind, record, size, 56, &(conditions + 1).to_le_bytes());
                }),
            ),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }

    #[test]
    fn a_scope_entry_record_that_breaks_one_rule_is_refused_for_it() {
        let (kind, size) = (SECTION_SCOPE_ENTRIES, SCOPE_ENTRY_RECORD_SIZE);
        let first = move |sections: &[QueryIndexSection]| {
            let section = sections.iter().find(|section| section.kind == kind)?;
            (0..section.count as usize)
                .find(|record| section.bytes[record * size] == CoverageViewId::All as u8)
        };
        assert!(first(&coverage_index_sections(&scoped_report()).unwrap()).is_some());
        let read = |edit: &dyn Fn(&mut Vec<QueryIndexSection>)| {
            let (_root, container) = index_of(&scoped_report(), edit);
            match CoverageIndex::new(&container)
                .unwrap()
                .scope_entries(CoverageViewId::All)
            {
                Ok(_) => "accepted".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(read(&|_| {}), "accepted");
        let set = |offset: usize, bytes: Vec<u8>| -> Edit {
            Box::new(move |s: &mut Vec<QueryIndexSection>| {
                let record = first(s).unwrap();
                patch(s, kind, record, size, offset, &bytes);
            })
        };
        let cases: Vec<(&str, Edit)> = vec![
            ("source-scope reserved bytes", set(2, vec![1])),
            ("source-scope reserved bytes", set(28, vec![1])),
            ("source-scope status", set(1, vec![3])),
            (
                "source-scope limitation annotation",
                set(24, 16u32.to_le_bytes().to_vec()),
            ),
            (
                "source-scope limitation annotation",
                Box::new(move |s: &mut Vec<QueryIndexSection>| {
                    let record = first(s).unwrap();
                    let count = u64_at(s, kind, record, size, 16);
                    let mask: u32 = if count == 0 { 1 } else { 0 };
                    patch(s, kind, record, size, 24, &mask.to_le_bytes());
                }),
            ),
        ];
        for (said, edit) in &cases {
            let got = read(edit.as_ref());
            assert!(got.contains(said), "{said}: {got}");
        }
    }
    /// Everything a query can read from an index, in every view.
    /// What every reader returns for every view, as text.
    fn everything_read(index: &CoverageIndex<'_>) -> String {
        let mut read = format!("{:?}\n", index.model().unwrap());
        for view in [
            CoverageViewId::All,
            CoverageViewId::Passed,
            CoverageViewId::Failed,
        ] {
            read += &format!("{view:?} summary {:?}\n", index.summary(view).unwrap());
            read += &format!("gaps {:?}\n", index.file_gaps(view, None, None).unwrap());
            for dimension in [
                CoverageDimension::Kind,
                CoverageDimension::Runner,
                CoverageDimension::Tests,
            ] {
                read += &format!(
                    "dimension {:?}\n",
                    index.dimensions(view, dimension).unwrap()
                );
            }
            read += &format!("scope {:?}\n", index.scope_entries(view).unwrap());
            read += &format!(
                "projection {:?}\n",
                index.projection(view, None, None).unwrap()
            );
            let lines = index.lines(view).unwrap();
            read += &format!("lines {lines:?}\n");
            for line in &lines {
                read += &format!(
                    "anchors {:?}\n",
                    index.anchors(view, &line.file, line.line).unwrap()
                );
                read += &format!(
                    "line {:?}\n",
                    index.line(view, &line.file, line.line).unwrap()
                );
            }
            for file in lines
                .iter()
                .map(|line| line.file.as_str())
                .collect::<BTreeSet<_>>()
            {
                read += &format!(
                    "decision gaps {:?}\n",
                    index.decision_gaps(view, None, None, file).unwrap()
                );
                read += &format!("in file {:?}\n", index.lines_in_file(view, file).unwrap());
                read += &format!(
                    "hits in file {:?}\n",
                    index.hit_metadata_in_file(view, file).unwrap()
                );
                read += &format!(
                    "details in file {:?}\n",
                    index.decision_details_in_file(view, file).unwrap()
                );
                read += &format!(
                    "limits in file {:?}\n",
                    index.limitations_in_file(view, file).unwrap()
                );
            }
            read += &format!("tests {:?}\n", index.test_summaries(view).unwrap());
            read += &format!("test details {:?}\n", index.test_details(view).unwrap());
            read += &format!("hits {:?}\n", index.hit_metadata(view).unwrap());
            read += &format!("limits {:?}\n", index.limitations(view).unwrap());
            read += &format!("decisions {:?}\n", index.decision_metadata(view).unwrap());
            read += &format!("details {:?}\n", index.decision_details(view).unwrap());
            read += &format!("phases {:?}\n", index.phase_summaries(view).unwrap());
        }
        read
    }

    /// A run whose passed view is its whole view has that view's records
    /// copied under the passed view's id, and every reader answers as it did
    /// when the passed view's records were built again.
    #[test]
    fn a_passed_view_that_is_the_whole_reads_as_when_built_again() {
        for mut whole in [report(), scoped_report(), phased_report()] {
            whole.filters.passed = whole.view.clone();
            whole.passed_is_whole = true;
            let copied = coverage_index_sections(&whole).unwrap();
            let mut built = coverage_index_sections_from::<_, CoverageIndexError>(
                [
                    (CoverageViewId::All, &whole.view),
                    (CoverageViewId::Passed, &whole.filters.passed),
                    (CoverageViewId::Failed, &whole.filters.failed),
                ]
                .map(Ok),
            )
            .unwrap();
            built.extend(mutation_sections(whole.mutation.as_ref()).unwrap());
            let read = |sections: &[QueryIndexSection]| {
                let root = root();
                let path = root.join("query-index.v1.bin");
                write_query_index(sections, &identity(), &path).unwrap();
                let container = QueryIndex::open(&path, &identity()).unwrap();
                // The index is closed before its directory is removed.
                everything_read(&CoverageIndex::new(&container).unwrap())
            };
            let (copied_read, built_read) = (read(&copied), read(&built));
            assert!(copied_read.contains("Passed summary"), "{copied_read}");
            assert_eq!(copied_read, built_read);
        }
    }

    /// A passed view that lacks only a skipped test that recorded nothing
    /// has the whole view's records copied, each test's by its own, and
    /// every reader answers as it did when they were built again; a passed
    /// view whose tests differ otherwise is built again.
    #[test]
    fn a_passed_view_without_a_silent_skipped_test_reads_as_when_built_again() {
        for mut run in [report(), scoped_report(), phased_report()] {
            run.filters.passed = run.view.clone();
            let mut skipped = run.view.tests[0].clone();
            skipped.id = "skipped-test".into();
            skipped.name = "a skipped test".into();
            skipped.outcome = "skipped".into();
            skipped.hits.clear();
            skipped.lines.clear();
            skipped.decisions.clear();
            run.view.tests.insert(0, skipped);
            // Not every result passed: one was skipped.
            run.passed_is_whole = false;
            assert!(copies_whole(&run.view, &run.filters.passed));
            let copied = coverage_index_sections(&run).unwrap();
            let mut built = coverage_index_sections_from::<_, CoverageIndexError>(
                [
                    (CoverageViewId::All, &run.view),
                    (CoverageViewId::Passed, &run.filters.passed),
                    (CoverageViewId::Failed, &run.filters.failed),
                ]
                .map(Ok),
            )
            .unwrap();
            built.extend(mutation_sections(run.mutation.as_ref()).unwrap());
            let read = |sections: &[QueryIndexSection]| {
                let root = root();
                let path = root.join("query-index.v1.bin");
                write_query_index(sections, &identity(), &path).unwrap();
                let container = QueryIndex::open(&path, &identity()).unwrap();
                everything_read(&CoverageIndex::new(&container).unwrap())
            };
            let (copied_read, built_read) = (read(&copied), read(&built));
            assert!(copied_read.contains("Passed summary"), "{copied_read}");
            assert_eq!(copied_read, built_read);
            run.filters.passed.tests[0].hits.clear();
            run.filters.passed.tests[0].hits.push("elsewhere".into());
            assert!(!copies_whole(&run.view, &run.filters.passed));
        }
    }

    /// A test whose lines, hits and decisions are the same in the whole view
    /// and the passed view has them written once, for both: each view reads
    /// every test's as its own.
    #[test]
    fn a_passed_tests_records_are_written_once_for_both_views() {
        for mut run in [report(), scoped_report(), phased_report()] {
            // A failed test in the whole view, which the passed view lacks.
            let mut failed = run.view.tests[0].clone();
            failed.id = "failed-test".into();
            failed.name = "a failed test".into();
            failed.outcome = "failed".into();
            run.filters.passed = run.view.clone();
            run.view.tests.push(failed);
            run.passed_is_whole = false;
            let mut sections = coverage_index_sections_from::<_, CoverageIndexError>(
                [
                    (CoverageViewId::All, &run.view),
                    (CoverageViewId::Passed, &run.filters.passed),
                    (CoverageViewId::Failed, &run.filters.failed),
                ]
                .map(Ok),
            )
            .unwrap();
            sections.extend(mutation_sections(run.mutation.as_ref()).unwrap());
            let lines = sections
                .iter()
                .find(|section| section.kind == SECTION_TEST_LINES)
                .unwrap();
            let written = run
                .view
                .tests
                .iter()
                .chain(&run.filters.failed.tests)
                .map(|test| test.lines.len())
                .sum::<usize>();
            assert_eq!(lines.count, written as u64);
            let root = root();
            let path = root.join("query-index.v1.bin");
            write_query_index(&sections, &identity(), &path).unwrap();
            let container = QueryIndex::open(&path, &identity()).unwrap();
            let index = CoverageIndex::new(&container).unwrap();
            for (view, expected) in [
                (CoverageViewId::All, &run.view),
                (CoverageViewId::Passed, &run.filters.passed),
                (CoverageViewId::Failed, &run.filters.failed),
            ] {
                let read = index
                    .test_details(view)
                    .unwrap()
                    .into_iter()
                    .map(|detail| {
                        (
                            detail.summary.id.clone(),
                            detail.lines,
                            detail.hits,
                            detail.decisions,
                        )
                    })
                    .collect::<Vec<_>>();
                let tests = expected
                    .tests
                    .iter()
                    .map(|test| {
                        (
                            test.id.as_str().to_owned(),
                            test.lines.clone(),
                            test.hits
                                .iter()
                                .map(|hit| hit.as_str().to_owned())
                                .collect::<Vec<_>>(),
                            test.decisions.clone(),
                        )
                    })
                    .collect::<Vec<_>>();
                assert_eq!(read, tests, "{view:?}");
            }
        }
    }

    /// A passed test is written once, for both views, only when its lines,
    /// hits and decisions are the whole view's record for record: any of
    /// them that differs, a test only the passed view has, or the failed
    /// view's tests are written for their own view. Each view reads its own
    /// tests, built view by view or with the whole view at hand.
    #[test]
    fn a_passed_test_shares_its_records_only_when_they_are_alike() {
        use crate::coverage_report::{SourceLine, TestCoverageResult, TestDecisionResult};
        let mut run = report();
        let base = run.view.tests[0].clone();
        assert!(!base.lines.is_empty() && !base.hits.is_empty() && !base.decisions.is_empty());
        type Change = Box<dyn Fn(&mut TestCoverageResult)>;
        let changes: Vec<(&str, Change)> = vec![
            ("alike", Box::new(|_| {})),
            (
                "a line more",
                Box::new(|test| {
                    test.lines.push(SourceLine {
                        file: "src/a.js".into(),
                        line: 9,
                    })
                }),
            ),
            ("another line", Box::new(|test| test.lines[0].line = 9)),
            (
                "a hit more",
                Box::new(|test| test.hits.push("elsewhere".into())),
            ),
            (
                "another hit",
                Box::new(|test| test.hits[0] = "elsewhere".into()),
            ),
            (
                "a decision more",
                Box::new(|test| {
                    test.decisions.push(TestDecisionResult {
                        id: "d".into(),
                        vectors: Vec::new(),
                    })
                }),
            ),
            (
                "another decision",
                Box::new(|test| test.decisions[0].id = "other".into()),
            ),
            (
                "a vector more",
                Box::new(|test| {
                    let vector = test.decisions[0].vectors[0].clone();
                    test.decisions[0].vectors.push(vector);
                }),
            ),
            (
                "another outcome",
                Box::new(|test| {
                    let vector = &mut test.decisions[0].vectors[0];
                    vector.outcome = !vector.outcome;
                }),
            ),
            (
                "other values",
                Box::new(|test| test.decisions[0].vectors[0].values = vec![Some(true), Some(true)]),
            ),
        ];
        run.view.tests.clear();
        run.filters.passed.tests.clear();
        for (name, change) in &changes {
            let mut whole = base.clone();
            whole.id = (*name).into();
            let mut passed = whole.clone();
            change(&mut passed);
            run.view.tests.push(whole);
            run.filters.passed.tests.push(passed);
        }
        let mut only_passed = base.clone();
        only_passed.id = "only passed".into();
        run.filters.passed.tests.push(only_passed);
        let mut failed = base.clone();
        failed.id = "failed".into();
        failed.outcome = "failed".into();
        run.view.tests.push(failed.clone());
        run.filters.failed.tests = vec![failed];
        run.passed_is_whole = false;
        let mut built = coverage_index_sections_from::<_, CoverageIndexError>(
            [
                (CoverageViewId::All, &run.view),
                (CoverageViewId::Passed, &run.filters.passed),
                (CoverageViewId::Failed, &run.filters.failed),
            ]
            .map(Ok),
        )
        .unwrap();
        built.extend(mutation_sections(run.mutation.as_ref()).unwrap());
        for sections in [built, coverage_index_sections(&run).unwrap()] {
            let count = |kind: u32| {
                sections
                    .iter()
                    .find(|section| section.kind == kind)
                    .unwrap()
                    .count as usize
            };
            // Only the test alike is written once.
            let lines = |tests: &[TestCoverageResult]| {
                tests.iter().map(|test| test.lines.len()).sum::<usize>()
            };
            assert_eq!(
                count(SECTION_TEST_LINES),
                lines(&run.view.tests) + lines(&run.filters.passed.tests) - base.lines.len()
                    + lines(&run.filters.failed.tests)
            );
            let root = root();
            let path = root.join("query-index.v1.bin");
            write_query_index(&sections, &identity(), &path).unwrap();
            let container = QueryIndex::open(&path, &identity()).unwrap();
            let index = CoverageIndex::new(&container).unwrap();
            for (view, expected) in [
                (CoverageViewId::All, &run.view),
                (CoverageViewId::Passed, &run.filters.passed),
                (CoverageViewId::Failed, &run.filters.failed),
            ] {
                let read = index
                    .test_details(view)
                    .unwrap()
                    .into_iter()
                    .map(|detail| {
                        (
                            detail.summary.id.clone(),
                            detail.lines,
                            detail.hits,
                            detail.decisions,
                        )
                    })
                    .collect::<Vec<_>>();
                let tests = expected
                    .tests
                    .iter()
                    .map(|test| {
                        (
                            test.id.clone(),
                            test.lines.clone(),
                            test.hits
                                .iter()
                                .map(|hit| hit.as_str().to_owned())
                                .collect::<Vec<_>>(),
                            test.decisions.clone(),
                        )
                    })
                    .collect::<Vec<_>>();
                assert_eq!(read, tests, "{view:?}");
            }
        }
        // A record marked as the passed view's too that is not the whole
        // view's, or marked otherwise, is refused.
        let marked = |record: usize, mark: u8| {
            let (_root, container) = index_of(&run, &move |s: &mut Vec<QueryIndexSection>| {
                patch(
                    s,
                    SECTION_TEST_LINES,
                    record,
                    TEST_LINE_RECORD_SIZE,
                    1,
                    &[mark],
                );
            });
            let index = CoverageIndex::new(&container).unwrap();
            index
                .test_details(CoverageViewId::Passed)
                .map(|_| ())
                .map_err(|error| format!("{error:?}"))
        };
        let passed_record = {
            let sections = coverage_index_sections(&run).unwrap();
            let section = sections
                .iter()
                .find(|section| section.kind == SECTION_TEST_LINES)
                .unwrap();
            (0..section.count as usize)
                .find(|record| {
                    section.bytes[record * TEST_LINE_RECORD_SIZE] == CoverageViewId::Passed as u8
                })
                .unwrap()
        };
        assert!(
            marked(passed_record, ALSO_PASSED)
                .unwrap_err()
                .contains("shared test record")
        );
        assert!(marked(0, 2).unwrap_err().contains("shared test record"));
    }

    /// A passed view whose lines, decisions, branches, points or phases
    /// differ from the whole view's is not the whole view's records.
    #[test]
    fn a_passed_view_whose_obligations_differ_is_not_copied() {
        let whole = [report(), scoped_report(), phased_report()]
            .into_iter()
            .map(|run| run.view)
            .find(|view| {
                !view.decisions.is_empty() && !view.branches.is_empty() && !view.points.is_empty()
            })
            .expect("a fixture view with decisions, branches and points");
        assert!(copies_whole(&whole, &whole.clone()));
        let mut decisions = whole.clone();
        decisions.decisions.pop();
        assert!(!copies_whole(&whole, &decisions));
        let mut branches = whole.clone();
        branches.branches.pop();
        assert!(!copies_whole(&whole, &branches));
        let mut points = whole.clone();
        points.points.pop();
        assert!(!copies_whole(&whole, &points));
        let mut lines = whole.clone();
        lines.lines.pop();
        assert!(!copies_whole(&whole, &lines));
        let phased = phased_report().view;
        assert!(!phased.phases.is_empty(), "the phased fixture has phases");
        let mut phases = phased.clone();
        phases.phases.pop();
        assert!(!copies_whole(&phased, &phases));
    }

    fn read_everything(index: &CoverageIndex<'_>) -> Result<usize, CoverageIndexError> {
        let mut read = 0;
        index.model()?;
        for view in [
            CoverageViewId::All,
            CoverageViewId::Passed,
            CoverageViewId::Failed,
        ] {
            index.summary(view)?;
            read += index.file_gaps(view, None, None)?.len();
            // By each kind and runner the view has, both at once too.
            let kinds = index.dimensions(view, CoverageDimension::Kind)?;
            let runners = index.dimensions(view, CoverageDimension::Runner)?;
            let filters = kinds
                .iter()
                .map(|kind| (kind.kind.clone(), None))
                .chain(runners.iter().map(|runner| (None, runner.runner.clone())))
                .chain(
                    kinds
                        .iter()
                        .zip(&runners)
                        .map(|(kind, runner)| (kind.kind.clone(), runner.runner.clone())),
                )
                .collect::<Vec<_>>();
            for (kind, runner) in &filters {
                read += index
                    .file_gaps(view, kind.as_deref(), runner.as_deref())?
                    .len();
                index.projection(view, kind.as_deref(), runner.as_deref())?;
            }
            read += usize::from(index.line(view, "nowhere.js", 1)?.is_some());
            for dimension in [
                CoverageDimension::Kind,
                CoverageDimension::Runner,
                CoverageDimension::Tests,
            ] {
                read += index.dimensions(view, dimension)?.len();
            }
            read += index.scope_entries(view)?.len();
            index.projection(view, None, None)?;
            let lines = index.lines(view)?;
            for line in &lines {
                read += index.anchors(view, &line.file, line.line)?.len();
                read += usize::from(index.line(view, &line.file, line.line)?.is_some());
            }
            read += lines.len();
            let files = lines
                .iter()
                .map(|line| line.file.as_str())
                .collect::<BTreeSet<_>>();
            for file in files {
                read += index.decision_gaps(view, None, None, file)?.len();
                for (kind, runner) in &filters {
                    read += index
                        .decision_gaps(view, kind.as_deref(), runner.as_deref(), file)?
                        .len();
                }
                read += index.lines_in_file(view, file)?.len();
                read += index.hit_metadata_in_file(view, file)?.len();
                read += index.decision_details_in_file(view, file)?.len();
                read += index.limitations_in_file(view, file)?.len();
            }
            read += index.test_summaries(view)?.len();
            read += index.test_details(view)?.len();
            read += index.hit_metadata(view)?.len();
            read += index.limitations(view)?.len();
            read += index.decision_metadata(view)?.len();
            read += index.decision_details(view)?.len();
            read += index.phase_summaries(view)?.len();
        }
        Ok(read)
    }

    /// A query missing what its command needs is refused naming it, as is
    /// a command no query answers, a diff with no newer run and a filter no
    /// view is.
    #[test]
    fn a_query_missing_what_its_command_needs_says_what() {
        use crate::indexed_query::{IndexedQueryError as E, IndexedQueryRequest, query_indexed};
        let report = report();
        let (_root, container) = index_of(&report, &|_| {});
        let index = CoverageIndex::new(&container).unwrap();
        let request = |command: &str, filter: &str, line: Option<usize>| -> IndexedQueryRequest {
            serde_json::from_value(serde_json::json!({
                "runId": "run", "filter": filter, "command": command, "line": line,
            }))
            .unwrap()
        };
        for (command, line, needs) in [
            ("line", None, "a file"),
            ("line", Some(2), "a file"),
            ("file-decisions", None, "a file"),
            ("test", None, "a test selector"),
            ("decision", None, "a decision selector"),
            ("file-detail", None, "a file"),
        ] {
            let refused = query_indexed(&index, None, &request(command, "all", line), None);
            assert!(
                matches!(&refused, Err(E::MissingArgument(argument)) if *argument == needs),
                "{command}: {:?}",
                refused.err()
            );
        }
        let file_without_line: IndexedQueryRequest = serde_json::from_value(serde_json::json!({
            "runId": "run", "filter": "all", "command": "line", "file": "src/a.js",
        }))
        .unwrap();
        assert!(matches!(
            query_indexed(&index, None, &file_without_line, None),
            Err(E::MissingArgument("a line"))
        ));
        assert!(matches!(
            query_indexed(&index, None, &request("fly", "all", None), None),
            Err(E::UnsupportedCommand(_))
        ));
        assert!(matches!(
            query_indexed(&index, None, &request("diff", "all", None), None),
            Err(E::MissingNewerRun)
        ));
        // A page of no mutants is no page.
        let no_page: IndexedQueryRequest = serde_json::from_value(serde_json::json!({
            "runId": "run", "filter": "all", "command": "mutants", "limit": 0,
        }))
        .unwrap();
        assert!(matches!(
            query_indexed(&index, None, &no_page, None),
            Err(E::Query(
                crate::coverage_query::QueryError::InvalidPagination
            ))
        ));
        // A reply holds a mutants answer only where it answered a mutants
        // query.
        let mutants: IndexedQueryRequest = serde_json::from_value(serde_json::json!({
            "runId": "run", "filter": "all", "command": "mutants",
        }))
        .unwrap();
        let answered = query_indexed(&index, None, &mutants, None).unwrap();
        assert!(answered.data.mutants().is_some());
        let summary = query_indexed(&index, None, &request("summary", "all", None), None).unwrap();
        assert!(summary.data.mutants().is_none());
        assert!(matches!(
            crate::indexed_query::execute_indexed_query(
                &index,
                None,
                &request("summary", "some", None),
                None
            ),
            Err(E::InvalidFilter(_))
        ));
    }

    /// Every query a command asks of an index, by kind and runner and as
    /// a diff with itself, each on its own: how many refused.
    fn query_each(index: &CoverageIndex<'_>) -> usize {
        let mut refused = 0;
        for command in [
            "files",
            "gaps",
            "file-decisions",
            "kinds",
            "runners",
            "summary",
            "scope",
            "line",
            "test",
            "decision",
            "file-detail",
            "minimize",
            "tests-without-evidence",
            "diff",
        ] {
            for (kind, runner) in [(None, None), (Some("unit"), Some("node:test"))] {
                let request: crate::indexed_query::IndexedQueryRequest =
                    serde_json::from_value(serde_json::json!({
                        "runId": "run", "filter": "all", "command": command,
                        "kind": kind, "runner": runner, "file": "src/a.js", "line": 2,
                        "selector": "test", "sort": null, "valid": true,
                        "testExitCode": 0, "stale": false, "staleReasons": null,
                        "target": null, "maxStates": null,
                    }))
                    .unwrap();
                let newer = crate::indexed_query::NewerQuery {
                    run_id: "newer",
                    index,
                };
                refused += usize::from(
                    crate::indexed_query::query_indexed(index, None, &request, Some(newer))
                        .is_err(),
                );
            }
        }
        refused
    }

    /// Every reader, in every view, each on its own: one refusing does not
    /// keep the others from reading.
    fn read_each(index: &CoverageIndex<'_>) -> usize {
        let mut refused = usize::from(index.model().is_err());
        for view in [
            CoverageViewId::All,
            CoverageViewId::Passed,
            CoverageViewId::Failed,
        ] {
            refused += usize::from(index.summary(view).is_err());
            refused += usize::from(index.file_gaps(view, None, None).is_err());
            let filters = [
                (Some("unit"), None),
                (None, Some("node:test")),
                (Some("unit"), Some("node:test")),
            ];
            for (kind, runner) in filters {
                refused += usize::from(index.file_gaps(view, kind, runner).is_err());
                refused += usize::from(index.projection(view, kind, runner).is_err());
                refused +=
                    usize::from(index.decision_gaps(view, kind, runner, "src/a.js").is_err());
            }
            for dimension in [
                CoverageDimension::Kind,
                CoverageDimension::Runner,
                CoverageDimension::Tests,
            ] {
                refused += usize::from(index.dimensions(view, dimension).is_err());
            }
            refused += usize::from(index.scope_entries(view).is_err());
            refused += usize::from(index.projection(view, None, None).is_err());
            // The fixtures' file and line are asked about whatever `lines`
            // says: a damaged lines page must not keep the others unread.
            let lines = index.lines(view);
            refused += usize::from(lines.is_err());
            let mut asked = lines
                .unwrap_or_default()
                .into_iter()
                .map(|line| (line.file, line.line))
                .collect::<BTreeSet<_>>();
            asked.insert(("src/a.js".into(), 2));
            for (file, line) in &asked {
                refused += usize::from(index.anchors(view, file, *line).is_err());
                refused += usize::from(index.line(view, file, *line).is_err());
            }
            for file in asked
                .iter()
                .map(|(file, _)| file.as_str())
                .collect::<BTreeSet<_>>()
            {
                refused += usize::from(index.decision_gaps(view, None, None, file).is_err());
                refused += usize::from(index.lines_in_file(view, file).is_err());
                refused += usize::from(index.hit_metadata_in_file(view, file).is_err());
                refused += usize::from(index.decision_details_in_file(view, file).is_err());
                refused += usize::from(index.limitations_in_file(view, file).is_err());
            }
            refused += usize::from(index.test_summaries(view).is_err());
            refused += usize::from(index.test_details(view).is_err());
            refused += usize::from(index.hit_metadata(view).is_err());
            refused += usize::from(index.limitations(view).is_err());
            refused += usize::from(index.decision_metadata(view).is_err());
            refused += usize::from(index.decision_details(view).is_err());
            refused += usize::from(index.phase_summaries(view).is_err());
        }
        refused
    }

    /// A page damaged on disk after the index was written and signed is
    /// refused where it is first read, by each reader that reads it: pages
    /// are authenticated as they are read, not when the index is opened.
    #[test]
    fn a_page_damaged_on_disk_is_refused_by_each_reader_that_reads_it() {
        for report in [report(), scoped_report()] {
            let kinds = coverage_index_sections(&report)
                .unwrap()
                .iter()
                .map(|section| section.kind)
                .collect::<Vec<_>>();
            let (root, container) = index_of(&report, &|_| {});
            let descriptors = kinds
                .iter()
                .map(|kind| container.descriptor(*kind).unwrap())
                .filter(|descriptor| descriptor.length > 0)
                .collect::<Vec<_>>();
            drop(container);
            let path = root.join("query-index.v1.bin");
            let pristine = fs::read(&path).unwrap();
            let mut refused = 0;
            for descriptor in descriptors {
                let mut bytes = pristine.clone();
                bytes[descriptor.offset as usize] ^= 0xff;
                fs::write(&path, &bytes).unwrap();
                let container = QueryIndex::open(&path, &identity()).unwrap();
                refused += match CoverageIndex::new(&container) {
                    Ok(index) => read_each(&index),
                    Err(_) => 1,
                };
            }
            assert!(refused > 0);
        }
    }

    /// Whatever one byte of a correctly signed index says, every reader
    /// returns a value or a typed error, never a panic: each byte of each
    /// section's first records is set in turn, which is also every record
    /// check those readers make: a reader that skips the first record (of
    /// another view, another file) still decodes the next.
    #[test]
    fn no_single_byte_of_a_signed_index_makes_a_reader_panic() {
        use crate::query_index::QUERY_INDEX_PAGE_SIZE;
        use sha2::{Digest, Sha256};

        for report in [report(), scoped_report(), phased_report(), empty_report()] {
            let sections = coverage_index_sections(&report).unwrap();
            let directory = root();
            let path = directory.join("query-index.v1.bin");
            write_query_index(&sections, &identity(), &path).unwrap();
            let container = QueryIndex::open(&path, &identity()).unwrap();
            read_everything(&CoverageIndex::new(&container).unwrap()).unwrap();
            let pristine = fs::read(&path).unwrap();

            // Build the projections only once. Each section worker changes
            // one byte and signs its page without spawning more workers for
            // every unchanged projection and page.
            let refused = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                let mut fuzzers = Vec::new();
                for section in &sections {
                    let size = section.record_size as usize;
                    if size == 0 || section.count == 0 || section.kind == SECTION_STRING_BYTES {
                        continue;
                    }
                    let descriptor = container.descriptor(section.kind).unwrap();
                    let (pristine, refused) = (&pristine, &refused);
                    fuzzers.push(crate::threads::spawn_scoped(scope, move || {
                        let directory = root();
                        let path = directory.join("query-index.v1.bin");
                        let records = (section.count as usize).min(3);
                        for (offset, value) in (0..size * records)
                            .flat_map(|offset| [(offset, 0xffu8), (offset, 0x01)])
                        {
                            let mut bytes = pristine.clone();
                            let start = descriptor.offset as usize;
                            let page = offset / QUERY_INDEX_PAGE_SIZE;
                            let first = start + page * QUERY_INDEX_PAGE_SIZE;
                            let end =
                                (first + QUERY_INDEX_PAGE_SIZE).min(start + section.bytes.len());
                            let digest = descriptor.digests_offset as usize + page * 32;
                            bytes[start + offset] = if section.bytes[offset] == value {
                                0
                            } else {
                                value
                            };
                            let signature = Sha256::digest(&bytes[first..end]);
                            bytes[digest..digest + 32].copy_from_slice(&signature);
                            fs::write(&path, &bytes).unwrap();
                            let container = QueryIndex::open(&path, &identity()).unwrap();
                            // The queries above the readers are swept over the first
                            // record's bytes only: every one of them over every byte
                            // took minutes, and they read what the readers read.
                            let queries = offset < size && value == 0xff;
                            let counted = match CoverageIndex::new(&container) {
                                Ok(index) if queries => read_each(&index) + query_each(&index),
                                Ok(index) => read_each(&index),
                                Err(_) => 1,
                            };
                            container.verify_all().unwrap();
                            refused.fetch_add(counted, std::sync::atomic::Ordering::Relaxed);
                        }
                    }));
                }
                fuzzers
                    .into_iter()
                    .for_each(|fuzzer| fuzzer.join().unwrap_or_else(crate::threads::rethrow));
            });
            assert!(
                refused.into_inner() > 0
                    || sections.iter().all(|section| section.count == 0
                        || section.record_size == 0
                        || section.kind == SECTION_STRING_BYTES)
            );
        }
    }

    /// A run with nothing in it: no point, no decision, no test.
    fn empty_report() -> CoverageReport {
        let mut report = report();
        for view in [
            &mut report.view,
            &mut report.filters.passed,
            &mut report.filters.failed,
        ] {
            view.tests.clear();
            view.test_files.clear();
            view.lines.clear();
            view.decisions.clear();
            view.points.clear();
            view.branches.clear();
            view.phases.clear();
            view.limitations.clear();
            view.coverage_by_kind.clear();
            view.coverage_by_runner.clear();
        }
        report
    }

    #[test]
    fn an_empty_run_is_indexed_and_read_as_nothing() {
        let report = empty_report();
        let (_root, container) = index_of(&report, &|_| {});
        let index = CoverageIndex::new(&container).unwrap();
        read_everything(&index).unwrap();
        assert!(
            index
                .test_summaries(CoverageViewId::All)
                .unwrap()
                .is_empty()
        );
        assert!(
            index
                .decision_gaps(CoverageViewId::All, None, None, "src/a.js")
                .unwrap()
                .is_empty()
        );
        assert!(
            index
                .lines_in_file(CoverageViewId::All, "src/a.js")
                .unwrap()
                .is_empty()
        );
    }

    /// Each value a coded byte holds is written and read back as itself; a
    /// value no byte stands for is refused at the write.
    #[test]
    fn each_coded_value_round_trips_and_an_unknown_one_is_refused() {
        let with = |edit: &dyn Fn(&mut CoverageReport)| {
            let mut report = report();
            edit(&mut report);
            report
        };
        let tests = |edit: &dyn Fn(&mut crate::coverage_report::TestCoverageResult)| {
            with(&|report: &mut CoverageReport| {
                for view in [
                    &mut report.view,
                    &mut report.filters.passed,
                    &mut report.filters.failed,
                ] {
                    view.tests.iter_mut().for_each(edit);
                }
            })
        };
        for outcome in [
            "passed",
            "failed",
            "flaky",
            "skipped",
            "timedOut",
            "interrupted",
            "unknown",
            "unstarted",
            "todo",
        ] {
            let report = tests(&|test| test.outcome = outcome.into());
            let (_root, container) = index_of(&report, &|_| {});
            let index = CoverageIndex::new(&container).unwrap();
            let read = index.test_summaries(CoverageViewId::All).unwrap();
            assert_eq!(read[0].outcome, outcome);
        }
        for role in ["test", "setup", "background"] {
            let report = tests(&|test| test.role = role.into());
            let (_root, container) = index_of(&report, &|_| {});
            let index = CoverageIndex::new(&container).unwrap();
            assert_eq!(
                index.test_summaries(CoverageViewId::All).unwrap()[0].role,
                role
            );
        }
        for (report, field) in [
            (
                tests(&|test| test.outcome = "pending".into()),
                "test outcome",
            ),
            (tests(&|test| test.role = "fixture".into()), "test role"),
        ] {
            assert!(
                matches!(
                    coverage_index_sections(&report),
                    Err(CoverageIndexError::InvalidRecord(refused)) if refused == field
                ),
                "{field}"
            );
        }
    }

    /// A report whose facts disagree is refused at the write, where the
    /// reader would refuse the index it made.
    #[test]
    fn a_report_that_contradicts_itself_is_refused_at_the_write() {
        let with = |edit: &dyn Fn(&mut CoverageView)| {
            let mut report = report();
            edit(&mut report.view);
            coverage_index_sections(&report)
        };
        type Refusal = (&'static str, Box<dyn Fn(&mut CoverageView)>);
        let refusals: Vec<Refusal> = vec![
            (
                "dimension name",
                Box::new(|view| view.coverage_by_kind[0].kind = None),
            ),
            (
                "dimension name",
                Box::new(|view| view.coverage_by_runner[0].runner = None),
            ),
            (
                "confidence level",
                Box::new(|view| view.lines[0].confidence.level = "felt".into()),
            ),
            (
                "confidence level",
                Box::new(|view| view.decisions[0].confidence.level = "felt".into()),
            ),
            (
                "confidence level",
                Box::new(|view| {
                    view.decisions[0].vector_observations[0].confidence.level = "felt".into();
                }),
            ),
            (
                "MC/DC vector width",
                Box::new(|view| {
                    view.decisions[0].vector_observations[0]
                        .vector
                        .values
                        .push(Some(true));
                }),
            ),
            (
                "decision without conditions",
                Box::new(|view| view.decisions[0].meta.conditions.clear()),
            ),
            (
                "source-scope status",
                Box::new(|view| {
                    view.scope = Some(serde_json::json!({
                        "version": 1, "mode": "automatic", "roots": ["."],
                        "entries": [{"file": "src/a.js", "status": "maybe", "reason": "r"}]
                    }));
                }),
            ),
        ];
        for (expected, edit) in &refusals {
            let refused = with(edit.as_ref());
            assert!(
                matches!(refused, Err(CoverageIndexError::InvalidRecord(what)) if what == *expected),
                "{expected}: {refused:?}"
            );
        }
        // Each value those fields may hold is written.
        assert!(with(&|view| view.lines[0].confidence.level = "action".into()).is_ok());
        assert!(
            with(&|view| {
                view.scope = Some(serde_json::json!({
                    "version": 1, "mode": "automatic", "roots": ["."],
                    "entries": [{"file": "src/a.js", "status": "ambiguous", "reason": "r"}]
                }));
            })
            .is_ok()
        );
        // A view that could not be built, or none at all.
        assert!(matches!(
            coverage_index_sections_from::<CoverageView, CoverageIndexError>(Vec::new()),
            Err(CoverageIndexError::InvalidRecord("no view of every test"))
        ));
        assert!(matches!(
            coverage_index_sections_from::<CoverageView, CoverageIndexError>([Err(
                CoverageIndexError::InvalidRecord("built")
            )]),
            Err(CoverageIndexError::InvalidRecord("built"))
        ));
    }

    /// Each value a summary's completeness holds, and a decision no test
    /// gave a vector, read back as written.
    #[test]
    fn a_blocked_summary_and_a_decision_without_vectors_round_trip() {
        for blocked in [None, Some(false), Some(true)] {
            let mut report = report();
            report.view.summary.completeness_blocked = blocked;
            for test in &mut report.view.tests {
                test.decisions
                    .iter_mut()
                    .for_each(|decision| decision.vectors.clear());
            }
            let (_root, container) = index_of(&report, &|_| {});
            let index = CoverageIndex::new(&container).unwrap();
            let summary = index.summary(CoverageViewId::All).unwrap();
            assert_eq!(summary.completeness_blocked, blocked);
        }
    }

    /// An index missing any section the reader needs is refused when it is
    /// opened, and string bytes that are not UTF-8 when a string is read.
    #[test]
    fn a_missing_section_or_damaged_text_is_refused() {
        let report = report();
        let kinds = coverage_index_sections(&report)
            .unwrap()
            .iter()
            .map(|section| section.kind)
            .collect::<Vec<_>>();
        for kind in kinds {
            let (_root, container) = index_of(&report, &move |s: &mut Vec<QueryIndexSection>| {
                s.retain(|section| section.kind != kind);
            });
            assert!(CoverageIndex::new(&container).is_err(), "section {kind}");
        }
        let (_root, container) = index_of(&report, &|s: &mut Vec<QueryIndexSection>| {
            let bytes = s
                .iter_mut()
                .find(|section| section.kind == SECTION_STRING_BYTES)
                .unwrap();
            bytes.bytes.iter_mut().for_each(|byte| *byte = 0xff);
        });
        let index = CoverageIndex::new(&container).unwrap();
        assert!(matches!(
            read_everything(&index),
            Err(CoverageIndexError::InvalidUtf8)
        ));
    }

    /// A section with no records answers as having nothing, and a relation
    /// range past the end of the address space is refused, not wrapped.
    #[test]
    fn an_empty_section_or_a_wrapping_range_is_refused_where_read() {
        let report = report();
        let emptied = |kind: u32| {
            index_of(&report, &move |s: &mut Vec<QueryIndexSection>| {
                let section = s.iter_mut().find(|section| section.kind == kind).unwrap();
                section.bytes.clear();
                section.count = 0;
            })
        };
        let (_root, container) = emptied(SECTION_PROJECTIONS);
        let index = CoverageIndex::new(&container).unwrap();
        assert!(index.projection(CoverageViewId::All, None, None).is_err());
        let (_root, container) = emptied(SECTION_DIMENSIONS);
        let index = CoverageIndex::new(&container).unwrap();
        assert!(
            index
                .dimensions(CoverageViewId::All, CoverageDimension::Kind)
                .unwrap()
                .is_empty()
        );
        // Each range a record names, starting at the last address: a line's
        // tests and phases, a vector's values, a test decision's vectors, a
        // decision's observations and conditions.
        for (kind, size, offset) in [
            (SECTION_LINES, LINE_RECORD_SIZE, 16),
            (SECTION_LINES, LINE_RECORD_SIZE, 32),
            (SECTION_TEST_VECTORS, TEST_VECTOR_RECORD_SIZE, 8),
            (SECTION_TEST_DECISIONS, TEST_DECISION_RECORD_SIZE, 16),
            (SECTION_DECISION_DETAILS, DECISION_DETAIL_RECORD_SIZE, 32),
            (SECTION_DECISION_DETAILS, DECISION_DETAIL_RECORD_SIZE, 48),
        ] {
            let (_root, container) = index_of(&report, &move |s: &mut Vec<QueryIndexSection>| {
                patch(s, kind, 0, size, offset, &u64::MAX.to_le_bytes());
                patch(s, kind, 0, size, offset + 8, &1u64.to_le_bytes());
            });
            let index = CoverageIndex::new(&container).unwrap();
            assert_ne!(read_each(&index), 0, "{kind} at {offset}");
        }
        // A condition's first witness, then its second, past the vectors.
        for at in [16, 24] {
            let (_root, container) = index_of(&report, &move |s: &mut Vec<QueryIndexSection>| {
                let (kind, size) = (SECTION_DECISION_CONDITIONS, DECISION_CONDITION_RECORD_SIZE);
                let section = s.iter_mut().find(|section| section.kind == kind).unwrap();
                section.bytes[0] |= 4;
                patch(s, kind, 0, size, 16, &0u64.to_le_bytes());
                patch(s, kind, 0, size, 24, &0u64.to_le_bytes());
                patch(s, kind, 0, size, at, &u64::MAX.to_le_bytes());
            });
            let index = CoverageIndex::new(&container).unwrap();
            assert_ne!(read_each(&index), 0, "witness at {at}");
        }
        // A vector of no values is read as one.
        let (_root, container) = index_of(&report, &|s: &mut Vec<QueryIndexSection>| {
            patch(
                s,
                SECTION_TEST_VECTORS,
                0,
                TEST_VECTOR_RECORD_SIZE,
                16,
                &0u64.to_le_bytes(),
            );
        });
        read_each(&CoverageIndex::new(&container).unwrap());
    }

    #[test]
    fn each_coverage_index_error_says_what_failed() {
        use super::CoverageIndexError as E;
        let messages = [
            E::from(crate::query_index::QueryIndexError::SizeOverflow),
            E::InvalidRecord("file id"),
            E::InvalidUtf8,
            E::SizeOverflow,
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "query index exceeds its format limits",
                "invalid coverage index: file id",
                "invalid UTF-8 in coverage index",
                "coverage index exceeds format limits",
            ]
        );
    }

    #[test]
    fn each_view_is_named_as_filters_write_it() {
        assert_eq!(
            [
                CoverageViewId::All,
                CoverageViewId::Passed,
                CoverageViewId::Failed
            ]
            .map(CoverageViewId::name),
            ["all", "passed", "failed"]
        );
    }
}
