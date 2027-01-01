//! Language-neutral reconstruction of coverage views from frozen obligations
//! and per-attempt evidence.
//!
//! This module deliberately knows nothing about JavaScript or any test runner.
//! Language frontends provide the manifest and normalized evidence records;
//! Rust owns merging, attempt outcomes, attribution confidence, filtering and
//! every structural coverage verdict.

use std::collections::{BTreeMap, BTreeSet, HashSet, hash_map::Entry};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use supercov_contracts::{COVERAGE_MODEL_SCHEMA_VERSION, FrontendRunDeclaration};

use crate::coverage_analysis::{
    AnalysisError, BranchCoverage, CoverageCoreInput, CoverageSummary, DecisionCoverage,
    McdcVector, PointCoverage, PointKind, analyze_core, find_witnesses_for_conditions,
};
use crate::evidence_archive::EvidenceArchiveEntry;
use crate::hits::Hits;
use crate::interned::{FastMap, Id, IdList, Interner};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionMeta {
    pub id: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub conditions: Vec<String>,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PointMeta {
    pub id: String,
    pub kind: PointKind,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchAlternativeMeta {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchMeta {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub alternatives: Vec<BranchAlternativeMeta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageManifest {
    pub decisions: Vec<DecisionMeta>,
    pub points: Vec<PointMeta>,
    pub branches: Vec<BranchMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<Value>,
    /// Obligation IDs the frontend declined to measure exactly. They stay in
    /// the manifest so the report can say what was not measured, but they must
    /// never be counted as uncovered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmeasured: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<Value>,
    /// Statements in test code that carry an assertion marker. Test code is
    /// not measured, so these are no obligation; they say where a passing
    /// assertion stood.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertion_sites: Vec<PointMeta>,
    /// Each instrumented module's ids in the order its probes number them,
    /// by the key the module carries instead: what evidence names
    /// `~p<key>.<place>` and `~d<key>.<place>` is read back through it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub probe_tables: BTreeMap<String, ProbeTableIds>,
    /// The coverage kinds the run measured, where `--metric` narrowed them:
    /// read from the archive's `metrics.json`, never from the manifest's own
    /// bytes. The analysis leaves every other kind's obligations out.
    #[serde(skip)]
    pub metrics: Option<Vec<String>>,
}

/// A module's point and decision ids, in the order its probes number them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeTableIds {
    pub points: Vec<String>,
    pub decisions: Vec<String>,
    /// Places whose probe the module dropped for the probe right before it,
    /// as `[place, leader]`: each hit of the leader is the place's hit too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<[usize; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "DecisionSnapshotRecord"
)]
pub struct DecisionSnapshot {
    /// The decision as the manifest has it. Evidence names a decision by id
    /// alone: its text came from the instrumented module, and in a browser
    /// chunk that was server code the bundler had otherwise removed.
    pub id: String,
    pub vectors: Vec<McdcVector>,
}

/// A decision as releases before 4.24.0 wrote it in evidence: with the
/// decision's text beside its id. Their runs are still read; the manifest has
/// the text, so the id is all that is kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RecordedDecision {
    pub id: String,
}

/// [`DecisionSnapshot`] as evidence holds it, in either release's shape.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecisionSnapshotRecord {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    meta: Option<RecordedDecision>,
    vectors: Vec<McdcVector>,
}

impl TryFrom<DecisionSnapshotRecord> for DecisionSnapshot {
    type Error = &'static str;

    fn try_from(record: DecisionSnapshotRecord) -> Result<Self, Self::Error> {
        let id = match (record.id, record.meta) {
            (Some(id), None) => id,
            (None, Some(meta)) => meta.id,
            (Some(_), Some(_)) => return Err("a decision with both `id` and `meta`"),
            (None, None) => return Err("missing field `id`"),
        };
        Ok(Self {
            id,
            vectors: record.vectors,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<McdcVector>,
    pub timestamp_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<String>,
    pub environment: String,
}

/// One observed (side selected, result truthy) pair of a value-position logical expression.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalVector {
    /// The right operand was evaluated (the left did not short-circuit).
    pub right: bool,
    /// The selected result was truthy.
    pub truthy: bool,
}

/// Distinct outcomes of one `logical-value` branch within a test; gives per-operand outcomes
/// once combined with the operator recorded in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalSnapshot {
    pub id: String,
    pub vectors: Vec<LogicalVector>,
}

/// One relational comparison site's operand relations (`lt`, `eq`, `gt`,
/// `unordered`, `other`), keyed `file:line:column`, and the infection probes'
/// outcomes: carried through the evidence for weak-mutation verdicts, never
/// counted in coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComparisonSnapshot {
    pub id: String,
    pub outcomes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "RuntimeSnapshotWire"
)]
pub struct RuntimeSnapshot {
    #[serde(default)]
    pub decisions: Vec<DecisionSnapshot>,
    #[serde(default)]
    pub hits: Hits,
    #[serde(default)]
    pub events: Vec<RuntimeEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logicals: Vec<LogicalSnapshot>,
    /// What each comparison and mutation probe saw: the values that decide
    /// whether a mutant there is infected (`docs/design/mutants.md`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comparisons: Vec<ComparisonSnapshot>,
    /// Every hit and decision vector of this snapshot is an explicit event of
    /// this phase. A frontend that observes a whole phase at once -- Python
    /// reads a phase's slot -- names the phase here instead of writing an
    /// event per observation, which on a 3,900-test run was three quarters
    /// of the evidence. The analysis reads it exactly as those events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<String>,
}

/// A snapshot as a frontend writes it: its events one record each, or as
/// columns (`eventColumns`), which a page's thousands of hits per test make a
/// quarter of the size, or in runs (`eventRuns`: Rust's, and those of Mocha,
/// Vitest and Jest in releases up to 5.2.13), or all of it but the comparisons
/// as a `log`. Each decodes to exactly the events it holds, so nothing that
/// reads a snapshot sees which form it was written in.
///
/// A reader keeps each text and each list of vectors as `T`, `D` and `L`:
/// one that only checks a snapshot (`Checked`) keeps none of them.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(deserialize = "EventRuns<T, D, L>: Deserialize<'de>, T: Deserialize<'de>"))]
struct RuntimeSnapshotWire<T = String, D = Vec<u64>, L = Vec<u8>> {
    #[serde(default)]
    decisions: Vec<DecisionSnapshot>,
    #[serde(default)]
    hits: Vec<T>,
    #[serde(default)]
    events: Vec<RuntimeEvent>,
    #[serde(default)]
    event_columns: Option<EventColumns>,
    #[serde(default)]
    event_runs: Option<EventRuns<T, D, L>>,
    #[serde(default)]
    log: Option<ProbeLog>,
    #[serde(default)]
    logicals: Vec<LogicalSnapshot>,
    #[serde(default)]
    comparisons: Vec<ComparisonSnapshot>,
    #[serde(default)]
    phase_id: Option<String>,
}

/// Consecutive events with a common clock and phase.
/// A run starts with a timestamp delta, phase (-1 for none), and count.
/// Nonnegative references index hits. The complement of a negative
/// reference indexes vectors in decision order, then observation order.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct EventRuns<T, D, L> {
    phases: Vec<T>,
    data: Vec<i64>,
    decisions: Vec<(T, D)>,
    logicals: Vec<(T, L)>,
}

/// A decision's conditions, from their number: in base three, the first
/// lowest (0 not evaluated, 1 false, 2 true), under a leading 1 that keeps
/// even a last one that was not evaluated in its place. Whether that 1 is
/// there.
fn conditions(mut encoded: u64, mut condition: impl FnMut(Option<bool>)) -> bool {
    while encoded > 1 {
        condition([None, Some(false), Some(true)][(encoded % 3) as usize]);
        encoded /= 3;
    }
    encoded == 1
}

/// snapshotVectorKey uses the low bit for the outcome.
fn snapshot_vector(key: u64) -> Result<McdcVector, String> {
    let mut values = Vec::new();
    if !conditions(key / 2, |value| values.push(value)) || values.len() > MOST_CONDITIONS {
        return Err(WRONG_DECISION.into());
    }
    Ok(McdcVector {
        values,
        outcome: key % 2 == 1,
    })
}

fn snapshot_logical(key: u8) -> Result<LogicalVector, String> {
    if key > 3 {
        return Err(WRONG_LOGICAL.into());
    }
    Ok(LogicalVector {
        right: key >= 2,
        truthy: key % 2 == 1,
    })
}

/// An event where its snapshot holds it.
struct EventAt<'a> {
    event_type: &'a str,
    id: &'a str,
    vector: Option<&'a McdcVector>,
    timestamp_ms: i64,
    phase_id: Option<&'a str>,
    environment: &'a str,
}

impl From<EventAt<'_>> for RuntimeEvent {
    fn from(event: EventAt<'_>) -> Self {
        Self {
            event_type: event.event_type.to_owned(),
            id: event.id.to_owned(),
            vector: event.vector.cloned(),
            timestamp_ms: event.timestamp_ms,
            phase_id: event.phase_id.map(str::to_owned),
            environment: event.environment.to_owned(),
        }
    }
}

/// The phase an event names by its place in `phases`: none is -1.
fn event_phase<T>(phases: &[T], at: i64) -> Result<Option<&T>, String> {
    if at == -1 {
        return Ok(None);
    }
    let phase = usize::try_from(at).ok().and_then(|at| phases.get(at));
    Ok(Some(phase.ok_or("an event phase outside its table")?))
}

/// The one of `held` an event names by its place, `what` being what they are.
fn held_at<'a, V>(held: &'a [V], at: i64, what: &str) -> Result<&'a V, String> {
    usize::try_from(at)
        .ok()
        .and_then(|at| held.get(at))
        .ok_or_else(|| format!("an event naming a {what} the snapshot does not have"))
}

impl<T, D, L> EventRuns<T, D, L> {
    /// Each run, in order: when it was, in which phase, and what it names.
    fn each_run(
        &self,
        mut run: impl FnMut(i64, Option<&T>, &[i64]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut data = self.data.as_slice();
        let mut timestamp_ms = 0_i64;
        while !data.is_empty() {
            let [delta, phase, count, rest @ ..] = data else {
                return Err("incomplete event run header".into());
            };
            timestamp_ms = timestamp_ms
                .checked_add(*delta)
                .ok_or("an event timestamp overflows")?;
            let phase_id = event_phase(&self.phases, *phase)?;
            let (references, tail) = usize::try_from(*count)
                .ok()
                .filter(|n| *n > 0)
                .and_then(|n| rest.split_at_checked(n))
                .ok_or("invalid event run length")?;
            data = tail;
            run(timestamp_ms, phase_id, references)?;
        }
        Ok(())
    }
}

impl EventRuns<String, Vec<u64>, Vec<u8>> {
    /// Each event, in order.
    fn each(
        &self,
        hits: &[String],
        decisions: &[DecisionSnapshot],
        mut event: impl FnMut(EventAt<'_>),
    ) -> Result<(), String> {
        let vectors = decisions
            .iter()
            .flat_map(|d| d.vectors.iter().map(|v| (&d.id, v)))
            .collect::<Vec<_>>();
        self.each_run(|timestamp_ms, phase_id, references| {
            references.iter().try_for_each(|&reference| {
                let (event_type, id, vector) = if reference < 0 {
                    let &(id, vector) = held_at(&vectors, !reference, "vector")?;
                    ("decision", id, Some(vector))
                } else {
                    ("hit", held_at(hits, reference, "hit")?, None)
                };
                event(EventAt {
                    event_type,
                    id,
                    vector,
                    timestamp_ms,
                    phase_id: phase_id.map(String::as_str),
                    environment: "server",
                });
                Ok(())
            })
        })
    }
}

/// Events by column. `type`, `phase` and `environment` index the tables of
/// their names (a phase of -1 is none), `t` holds each timestamp as its
/// difference from the one before it (the first from 0), and `vector` holds
/// each decision event's vector under its position. An `id` is the event's
/// id, or, where it is one of the snapshot's hits, that hit's position in
/// `hits`: a test's every first hit is in both, and writing each id twice
/// was a third of what a test's evidence held.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventColumns {
    types: Vec<String>,
    phases: Vec<String>,
    environments: Vec<String>,
    id: Vec<EventId>,
    #[serde(rename = "type")]
    event_type: Vec<usize>,
    phase: Vec<i64>,
    environment: Vec<usize>,
    t: Vec<i64>,
    #[serde(default)]
    vector: BTreeMap<usize, McdcVector>,
}

/// An event's id as a column holds it: written out, or the position of the
/// snapshot's hit it is.
enum EventId {
    Text(String),
    Hit(usize),
}

/// Written out, or a hit's position.
#[cfg(test)]
impl schemars::JsonSchema for EventId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "EventId".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "anyOf": [generator.subschema_for::<String>(), generator.subschema_for::<usize>()]
        })
    }
}

impl<'de> Deserialize<'de> for EventId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = EventId;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an event id or the position of a hit")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<EventId, E> {
                Ok(EventId::Text(value.to_owned()))
            }
            // A position no snapshot has is refused where it is looked up.
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<EventId, E> {
                Ok(EventId::Hit(usize::try_from(value).unwrap_or(usize::MAX)))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl EventColumns {
    /// Each event, in order.
    fn each<T: AsRef<str>>(
        &self,
        hits: &[T],
        mut event: impl FnMut(EventAt<'_>),
    ) -> Result<(), String> {
        let count = self.id.len();
        if [
            self.event_type.len(),
            self.phase.len(),
            self.environment.len(),
            self.t.len(),
        ]
        .iter()
        .any(|length| *length != count)
        {
            return Err("event columns of different lengths".into());
        }
        // Both streams are in event order. Advance the sparse vector
        // column once per decision, without searching it for every hit.
        let mut vectors = self.vector.iter().peekable();
        let mut timestamp_ms = 0_i64;
        for (index, id) in self.id.iter().enumerate() {
            let id = match id {
                EventId::Text(id) => id,
                EventId::Hit(at) => hits
                    .get(*at)
                    .ok_or("an event naming a hit the snapshot does not have")?
                    .as_ref(),
            };
            timestamp_ms = timestamp_ms
                .checked_add(self.t[index])
                .ok_or("an event timestamp overflows")?;
            event(EventAt {
                event_type: self
                    .types
                    .get(self.event_type[index])
                    .ok_or("an event type outside its table")?,
                id,
                phase_id: event_phase(&self.phases, self.phase[index])?.map(String::as_str),
                environment: self
                    .environments
                    .get(self.environment[index])
                    .ok_or("an event environment outside its table")?,
                vector: vectors
                    .next_if(|(at, _)| **at == index)
                    .map(|(_, vector)| vector),
                timestamp_ms,
            });
        }
        if vectors.next().is_some() {
            return Err("an event vector without its event".into());
        }
        Ok(())
    }
}

impl TryFrom<RuntimeSnapshotWire> for RuntimeSnapshot {
    type Error = String;

    fn try_from(mut wire: RuntimeSnapshotWire) -> Result<Self, Self::Error> {
        if let Some(log) = wire.log_alone()? {
            return Ok(RuntimeSnapshot {
                comparisons: wire.comparisons,
                ..log.into_snapshot()?
            });
        }
        wire.unpack_vectors()?;
        let mut events = std::mem::take(&mut wire.events);
        events.reserve(wire.event_columns.as_ref().map_or(0, |held| held.id.len()));
        wire.each_packed_event(|event| events.push(event.into()))?;
        Ok(RuntimeSnapshot {
            decisions: wire.decisions,
            hits: wire.hits.into(),
            events,
            logicals: wire.logicals,
            comparisons: wire.comparisons,
            phase_id: wire.phase_id,
        })
    }
}

impl<T, D, L> RuntimeSnapshotWire<T, D, L> {
    /// Its log, which holds all but its comparisons where it has one.
    fn log_alone(&mut self) -> Result<Option<ProbeLog>, String> {
        let Some(log) = self.log.take() else {
            return Ok(None);
        };
        let alone = self.hits.is_empty()
            && self.decisions.is_empty()
            && self.logicals.is_empty()
            && self.events.is_empty()
            && self.event_columns.is_none()
            && self.event_runs.is_none()
            && self.phase_id.is_none();
        if !alone {
            return Err("a snapshot mixing a log with other events".into());
        }
        let requests = log.contexts.iter().any(|at| at.request.is_some());
        if requests || log.probes.iter().any(|probe| probe.of_test().is_none()) {
            return Err("a snapshot's log holding what no snapshot does".into());
        }
        Ok(Some(log))
    }

    /// Its event runs, which hold all its events and vectors where it has
    /// any.
    fn runs_alone(&mut self) -> Result<Option<&mut EventRuns<T, D, L>>, String> {
        let Some(runs) = &mut self.event_runs else {
            return Ok(None);
        };
        if self.event_columns.is_some() || !self.events.is_empty() {
            return Err("a snapshot mixing event runs with other events".into());
        }
        if !self.decisions.is_empty() || !self.logicals.is_empty() {
            return Err("a snapshot mixing event runs with other vectors".into());
        }
        Ok(Some(runs))
    }
}

impl RuntimeSnapshotWire {
    /// Puts the vectors its event runs hold where a snapshot has them.
    fn unpack_vectors(&mut self) -> Result<(), String> {
        let Some(runs) = self.runs_alone()? else {
            return Ok(());
        };
        let (decisions, logicals) = (
            std::mem::take(&mut runs.decisions),
            std::mem::take(&mut runs.logicals),
        );
        self.decisions = decisions
            .into_iter()
            .map(|(id, keys)| {
                let vectors = keys
                    .into_iter()
                    .map(snapshot_vector)
                    .collect::<Result<_, _>>()?;
                Ok(DecisionSnapshot { id, vectors })
            })
            .collect::<Result<_, String>>()?;
        self.logicals = logicals
            .into_iter()
            .map(|(id, keys)| {
                let vectors = keys
                    .into_iter()
                    .map(snapshot_logical)
                    .collect::<Result<_, _>>()?;
                Ok(LogicalSnapshot { id, vectors })
            })
            .collect::<Result<_, String>>()?;
        Ok(())
    }

    /// Each event its runs or its columns hold, in order.
    fn each_packed_event(&self, mut event: impl FnMut(EventAt<'_>)) -> Result<(), String> {
        if let Some(runs) = &self.event_runs {
            runs.each(&self.hits, &self.decisions, &mut event)?;
        }
        if let Some(columns) = &self.event_columns {
            columns.each(&self.hits, event)?;
        }
        Ok(())
    }
}

/// A text read to its end, of which nothing is kept.
struct Said;

impl AsRef<str> for Said {
    fn as_ref(&self) -> &str {
        ""
    }
}

impl<'de> Deserialize<'de> for Said {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Said;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string")
            }
            fn visit_str<E>(self, _: &str) -> Result<Said, E> {
                Ok(Said)
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

/// The vectors of a decision or of a selection, by their numbers, of which a
/// check keeps how many there are and what is wrong with the first that is
/// none.
struct Vectors<K> {
    count: usize,
    wrong: Option<&'static str>,
    of: std::marker::PhantomData<K>,
}

/// A number a vector is written as.
trait VectorKey: for<'de> Deserialize<'de> {
    /// What is wrong with it, where it is no vector's.
    fn wrong(self) -> Option<&'static str>;
}

const WRONG_DECISION: &str = "invalid decision key";
const WRONG_LOGICAL: &str = "invalid logical outcome";
/// The conditions a decision has at most.
const MOST_CONDITIONS: usize = 30;

impl VectorKey for u64 {
    fn wrong(self) -> Option<&'static str> {
        let mut count = 0;
        let whole = conditions(self / 2, |_| count += 1);
        (!whole || count > MOST_CONDITIONS).then_some(WRONG_DECISION)
    }
}

impl VectorKey for u8 {
    fn wrong(self) -> Option<&'static str> {
        (self > 3).then_some(WRONG_LOGICAL)
    }
}

impl<'de, K: VectorKey> serde::de::Visitor<'de> for Vectors<K> {
    type Value = Self;
    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a sequence")
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut keys: A) -> Result<Self, A::Error> {
        while let Some(key) = keys.next_element::<K>()? {
            self.count += 1;
            self.wrong = self.wrong.or(key.wrong());
        }
        Ok(self)
    }
}

impl<'de, K: VectorKey> Deserialize<'de> for Vectors<K> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(Self {
            count: 0,
            wrong: None,
            of: std::marker::PhantomData,
        })
    }
}

/// Evidence read to its end and found whole, of which this is all that is
/// kept: whether anything was observed. It is refused where, and for what,
/// reading it to use it is.
#[derive(Default, Deserialize)]
#[serde(try_from = "RuntimeSnapshotWire<Said, Vectors<u64>, Vectors<u8>>")]
pub(crate) struct Checked {
    pub(crate) observed: bool,
}

impl TryFrom<RuntimeSnapshotWire<Said, Vectors<u64>, Vectors<u8>>> for Checked {
    type Error = String;

    fn try_from(
        mut wire: RuntimeSnapshotWire<Said, Vectors<u64>, Vectors<u8>>,
    ) -> Result<Self, Self::Error> {
        if let Some(log) = wire.log_alone()? {
            log.check()?;
            return Ok(Self {
                observed: log.observed(),
            });
        }
        let hits = wire.hits.len();
        let mut observed = hits > 0 || !wire.decisions.is_empty() || !wire.events.is_empty();
        if let Some(runs) = wire.runs_alone()? {
            let decisions = runs.decisions.iter().map(|(_, vectors)| vectors.wrong);
            let logicals = runs.logicals.iter().map(|(_, vectors)| vectors.wrong);
            if let Some(wrong) = decisions.chain(logicals).flatten().next() {
                return Err(wrong.into());
            }
            let vectors = runs.decisions.iter().map(|(_, vectors)| vectors.count);
            let (hits, vectors) = (vec![(); hits], vec![(); vectors.sum()]);
            // Its events are hits and decisions of these.
            observed |= !runs.decisions.is_empty();
            runs.each_run(|_, _, references| {
                references.iter().try_for_each(|&reference| {
                    if reference < 0 {
                        held_at(&vectors, !reference, "vector")
                    } else {
                        held_at(&hits, reference, "hit")
                    }
                    .map(|&()| ())
                })
            })?;
        }
        if let Some(columns) = &wire.event_columns {
            columns.each(&wire.hits, |_| observed = true)?;
        }
        Ok(Self { observed })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionScope {
    pub version: usize,
    pub run_id: String,
    pub worker_id: String,
    pub test_id: String,
    pub test_key: String,
    pub retry: usize,
    pub attempt_id: String,
}

/// A server can report the same probe and value millions of times.
/// Share only this immutable part. Every occurrence has its own clock,
/// request, phase and scope and still serializes as a full record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ServerProbe {
    #[serde(rename = "type")]
    pub record_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<McdcVector>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What a `comparison` record's site saw (`lt`, `same`, ...), or which
    /// way a `logical` record's selection went (`SF`, `ST`, `RF`, `RT`: the
    /// short or right side, falsy or truthy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// Which way a selection went, by its record's outcome: whether the right
/// side was evaluated, and whether the result was truthy.
const SELECTIONS: [(&str, bool, bool); 4] = [
    ("SF", false, false),
    ("ST", false, true),
    ("RF", true, false),
    ("RT", true, true),
];

/// What of a probe a test's own snapshot keeps under its id.
enum Kept<'a> {
    Hit,
    Vector(&'a McdcVector),
    Selection(LogicalVector),
}

impl ServerProbe {
    /// Its id with what a test's snapshot keeps of it, if it is of a kind
    /// that has a place there.
    fn of_test(&self) -> Option<(&str, Kept<'_>)> {
        let kept = match (
            self.record_type.as_str(),
            &self.vector,
            self.outcome.as_deref(),
        ) {
            ("hit", None, None) => Kept::Hit,
            ("decision", Some(vector), None) => Kept::Vector(vector),
            ("logical", None, Some(outcome)) => Kept::Selection(selection(outcome)?),
            _ => return None,
        };
        self.id.as_deref().zip(Some(kept))
    }
}

fn selection(outcome: &str) -> Option<LogicalVector> {
    SELECTIONS
        .iter()
        .find(|(name, ..)| *name == outcome)
        .map(|&(_, right, truthy)| LogicalVector { right, truthy })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "ServerRecordWire"
)]
pub struct ServerRecord {
    #[serde(flatten)]
    pub probe: std::sync::Arc<ServerProbe>,
    #[serde(flatten)]
    pub context: std::sync::Arc<ServerContext>,
}

/// A burst of server hits can name the same request, phase, scope and
/// millisecond thousands of times. Share only identical contexts and
/// retain a record per occurrence in its original position.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ServerContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<std::sync::Arc<ExecutionScope>>,
    /// Made while the server handled a request that named no test -- a
    /// webhook a mock server sends -- numbered per request in its process.
    /// Only such work is credited by time: start-up and a test process's own
    /// module loading are not a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
}

impl std::ops::Deref for ServerRecord {
    type Target = ServerProbe;
    fn deref(&self) -> &ServerProbe {
        &self.probe
    }
}

/// A server record's note, first in what each writer wrote, that the writer
/// records values: every outcome its comparisons, selections and probes saw,
/// as `comparison` and `logical` records. Its silence about a value is then
/// what a snapshot's is; a runtime older than these records writes no note.
pub const SERVER_VALUES_RECORD: &str = "values";

/// [`ServerRecord`] as evidence holds it. A decision record of a release
/// before 4.24.0 named its decision in `meta` rather than by `id`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(deserialize = "S: Deserialize<'de>"))]
struct ServerRecordWire<S = ExecutionScope> {
    #[serde(rename = "type")]
    record_type: String,
    #[serde(default)]
    meta: Option<RecordedDecision>,
    #[serde(default)]
    vector: Option<McdcVector>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    timestamp_ms: Option<i64>,
    #[serde(default)]
    phase_id: Option<String>,
    #[serde(default)]
    scope: Option<S>,
    #[serde(default)]
    request: Option<u64>,
    #[serde(default)]
    outcome: Option<String>,
}

impl TryFrom<ServerRecordWire> for ServerRecord {
    type Error = &'static str;

    fn try_from(record: ServerRecordWire) -> Result<Self, Self::Error> {
        record.finish(|scope| Ok(scope.into()), |error| error)
    }
}

impl<S> ServerRecordWire<S> {
    fn finish<E>(
        self,
        scope: impl FnOnce(S) -> Result<std::sync::Arc<ExecutionScope>, E>,
        invalid: impl FnOnce(&'static str) -> E,
    ) -> Result<ServerRecord, E> {
        let record = self;
        let id = match (record.id, record.meta) {
            (Some(_), Some(_)) => return Err(invalid("a record with both `id` and `meta`")),
            (id, meta) => id.or(meta.map(|meta| meta.id)),
        };
        Ok(ServerRecord {
            probe: ServerProbe {
                record_type: record.record_type,
                vector: record.vector,
                id,
                outcome: record.outcome,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: record.timestamp_ms,
                phase_id: record.phase_id,
                scope: record.scope.map(scope).transpose()?,
                request: record.request,
            }
            .into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoveragePhase {
    pub id: String,
    pub kind: String,
    pub operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caused_by_phase_id: Option<String>,
    pub started_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestProvenance {
    pub runner: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub source: String,
    /// The labels the test carries, without a leading `@`: a Playwright tag
    /// or an `@word` in a title, a pytest marker, an RSpec or Cucumber tag, a
    /// JUnit `@Tag`. Read from what the runner already hands over, in its
    /// order, each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl Default for TestProvenance {
    fn default() -> Self {
        Self {
            runner: "unknown".into(),
            kind: "unknown".into(),
            project: None,
            source: "unknown".into(),
            tags: Vec::new(),
        }
    }
}

/// A stored test result with every runtime event decoded.
pub type RawTestResult = TestResultRecord<RuntimeSnapshot>;

/// A test result as a run that ends reads its own: it checks all of them,
/// and needs who ran each, how long it took, and whether it observed
/// anything. Making each one's records only to free them again was a fifth
/// of what such a run took after its tests.
pub(crate) type CheckedTestResult = TestResultRecord<Checked, Checked, Checked>;

impl CheckedTestResult {
    pub(crate) fn observed(&self) -> bool {
        !self.phases.is_empty()
            || self.server.observed
            || self
                .runtime
                .iter()
                .chain(&self.browser)
                .any(|snapshot| snapshot.observed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "TestResultWire<S, B>"
)]
#[cfg_attr(
    test,
    schemars(
        rename = "RawTestResult",
        bound = "S: schemars::JsonSchema, B: schemars::JsonSchema, V: Default + Serialize, P: schemars::JsonSchema"
    )
)]
#[serde(bound(
    deserialize = "S: Deserialize<'de>, B: Deserialize<'de>, V: ServerWork, P: From<Vec<CoveragePhase>>"
))]
pub struct TestResultRecord<S, B = RuntimeSnapshot, V = Vec<ServerRecord>, P = Vec<CoveragePhase>> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ExecutionScope>,
    pub test: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_status: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flaky: bool,
    pub provenance: TestProvenance,
    pub role: String,
    /// How exactly this test's coverage could be credited to it.
    ///
    /// `exact` is the ordinary case and the default, so a frontend that has
    /// not been taught the difference keeps its behaviour. `run-wide` says the
    /// test ran and reached code, and that nothing can say which code: a Go
    /// test that called `t.Parallel()` stores into the same probe array as the
    /// tests running beside it.
    ///
    /// The distinction is the whole point of the field. A test that reached
    /// nothing and a test whose reach cannot be narrowed both have an empty
    /// hit set, and reporting the second as the first is a wrong number
    /// wearing the shape of a right one.
    pub attribution: String,
    /// An archive writer can borrow the original phases while packing the snapshots.
    pub phases: P,
    pub runtime: Vec<S>,
    pub browser: Vec<B>,
    #[cfg_attr(test, schemars(schema_with = "inline_server_schema"))]
    pub server: V,
    /// When the attempt ran, on the runner's clock: its first and last
    /// moment, in milliseconds since the epoch. Server work that names no
    /// test is judged by it; a frontend that runs each test in a process of
    /// its own has no need of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<[i64; 2]>,
    /// How long the test took, in milliseconds, as its runner measured it:
    /// the strong pass orders a mutant's tests by it and sets their time
    /// limits from it. Nothing else reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// [`TestResultRecord`] as evidence holds it. A test's process can leave its
/// id to be worked out of what names it, and leaves out what it recorded
/// itself is of: the test the record is of.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(deserialize = "S: Deserialize<'de>, B: Deserialize<'de>"))]
#[cfg_attr(
    test,
    schemars(bound = "S: schemars::JsonSchema, B: schemars::JsonSchema")
)]
struct TestResultWire<S, B> {
    test_id: Option<String>,
    registration: Option<crate::registration::Registration>,
    scope: Option<OwnScope>,
    test: String,
    test_file: Option<String>,
    title: Option<String>,
    retry: Option<usize>,
    status: Option<String>,
    expected_status: Option<String>,
    #[serde(default)]
    flaky: bool,
    #[serde(default)]
    provenance: TestProvenance,
    #[serde(default = "default_test_role")]
    role: String,
    #[serde(default = "default_attribution")]
    attribution: String,
    #[serde(default)]
    phases: Vec<CoveragePhase>,
    #[serde(default)]
    runtime: Vec<S>,
    #[serde(default)]
    browser: Vec<B>,
    #[serde(default, deserialize_with = "server_work")]
    #[cfg_attr(test, schemars(schema_with = "inline_server_schema"))]
    server: InlineWork,
    span: Option<[i64; 2]>,
    duration_ms: Option<u64>,
}

/// The scope a test's own record has.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnScope {
    version: usize,
    run_id: String,
    worker_id: String,
    test_id: Option<String>,
    test_key: String,
    retry: usize,
    attempt_id: String,
}

impl<S, B, V: ServerWork, P: From<Vec<CoveragePhase>>> TryFrom<TestResultWire<S, B>>
    for TestResultRecord<S, B, V, P>
{
    type Error = &'static str;

    fn try_from(record: TestResultWire<S, B>) -> Result<Self, Self::Error> {
        let test_id = record.test_id.or_else(|| {
            let (runner, file) = (&record.provenance.runner, record.test_file.as_deref());
            let named = record.registration?;
            Some(named.test_id(runner, file, &record.test, &record.role))
        });
        let scope = record
            .scope
            .map(|own| {
                let test_id = own.test_id.or_else(|| test_id.clone());
                Ok::<_, Self::Error>(ExecutionScope {
                    version: own.version,
                    run_id: own.run_id,
                    worker_id: own.worker_id,
                    test_id: test_id.ok_or("a scope of a test with no id")?,
                    test_key: own.test_key,
                    retry: own.retry,
                    attempt_id: own.attempt_id,
                })
            })
            .transpose()?;
        let server = match record.server {
            InlineWork::Attempt(attempt) => {
                let named = attempt.scope.as_ref().or(scope.as_ref());
                named.ok_or("what a test recorded, with no scope")?;
                V::of_attempt(*attempt, &scope)?
            }
            InlineWork::Records(records) => V::of_records(records),
        };
        Ok(Self {
            test_id,
            scope,
            test: record.test,
            test_file: record.test_file,
            title: record.title,
            retry: record.retry,
            status: record.status,
            expected_status: record.expected_status,
            flaky: record.flaky,
            provenance: record.provenance,
            role: record.role,
            attribution: record.attribution,
            phases: record.phases.into(),
            runtime: record.runtime,
            browser: record.browser,
            server,
            span: record.span,
            duration_ms: record.duration_ms,
        })
    }
}

// What counts as a large result here. A small one can share probes with
// other tests without repeating a single one itself. Avoid building a second
// index for those tests.
const SERVER_BLOCK_SIZE: usize = 16_384;

/// What a finished test recorded in its own process, in its result: a log.
/// Releases up to 5.2.13 wrote it as blocks, and the test's scope with it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct InlineAttempt {
    scope: Option<ExecutionScope>,
    #[serde(default)]
    log: ProbeLog,
    #[serde(default)]
    blocks: Vec<ServerBlock>,
}

/// A block records each probe and phase once. Only the repeated names are
/// shared. Each occurrence keeps its own time and position, even on a return
/// to a previous phase.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct ServerBlock {
    probes: Vec<ServerProbe>,
    phases: Vec<Option<String>>,
    rows: Vec<(usize, i64, Vec<usize>)>,
}

/// What a process or a test reached, as numbers ("The log" in the runtime):
/// `ids` has one for each probe a context reached, in order. Its lowest two
/// bits say which of these it is; `point` and `decision` count through the
/// process's modules.
///
/// - 0: the hit of a point, `4 * point`
/// - 1: what a selection at a point gave, `4 * (4 * point + outcome) + 1`
/// - 2: a decision's vector, `4 * (DECISION_KEYS * decision + key) + 2`
/// - 3: one of the log's own `probes`, `4 * index + 3`
#[derive(Default, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(try_from = "WrittenLog")]
struct ProbeLog {
    modules: Vec<LogModule>,
    /// What no module numbers.
    probes: Vec<ServerProbe>,
    contexts: Vec<LogContext>,
    /// When and where the ids were reached, one for each change of either:
    /// the position in `ids` it is from, an index into `contexts`, and the
    /// milliseconds since the one before.
    marks: Vec<(usize, usize, i64)>,
    ids: Vec<usize>,
}

/// A module a log's ids name: its key, its first point and how many it has,
/// its first decision and how many it has.
type LogModule = (String, usize, usize, usize, usize);

/// A log as it is written: its modules and its ids are text, and lists of them
/// in what 5.2.14 wrote. A mark's position in a text is of the byte its first
/// number starts at.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct WrittenLog {
    modules: TextOrList<LogModule>,
    probes: Vec<ServerProbe>,
    contexts: Vec<LogContext>,
    marks: Vec<(usize, usize, i64)>,
    ids: TextOrList<usize>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
enum TextOrList<T> {
    Text(String),
    List(Vec<T>),
}

impl TryFrom<WrittenLog> for ProbeLog {
    type Error = &'static str;

    fn try_from(written: WrittenLog) -> Result<Self, Self::Error> {
        let mut marks = written.marks;
        let modules = match written.modules {
            TextOrList::Text(text) => {
                let rows = text.split(',').filter(|row| !row.is_empty());
                let modules = rows.map(log_module).collect::<Option<_>>();
                modules.ok_or("a log's modules out of form")?
            }
            TextOrList::List(modules) => modules,
        };
        let ids = match written.ids {
            TextOrList::Text(text) => {
                let text = LogText {
                    text: text.as_bytes(),
                    at: 0,
                };
                text.ids(&mut marks)?
            }
            TextOrList::List(ids) => ids,
        };
        Ok(Self {
            modules,
            probes: written.probes,
            contexts: written.contexts,
            marks,
            ids,
        })
    }
}

/// A module from its text, `key point points decision decisions`.
fn log_module(text: &str) -> Option<LogModule> {
    let fields = text.rsplitn(5, ' ').collect::<Vec<_>>();
    let [decisions, decision, points, point, key] = fields[..] else {
        return None;
    };
    let numbers = [point, points, decision, decisions].map(str::parse);
    let [Ok(point), Ok(points), Ok(decision), Ok(decisions)] = numbers else {
        return None;
    };
    Some((key.to_owned(), point, points, decision, decisions))
}

/// The numbers of a log as text ("The log" in the runtime). A point is written
/// as how far it is from the last one, and a decision from the last decision.
struct LogText<'a> {
    text: &'a [u8],
    at: usize,
}

impl LogText<'_> {
    /// The ids, with each of `marks` at one of them.
    fn ids(mut self, marks: &mut [(usize, usize, i64)]) -> Result<Vec<usize>, &'static str> {
        let mut marks = marks.iter_mut().peekable();
        let mut ids = Vec::with_capacity(self.text.len());
        let (mut point, mut decision) = (0, 0);
        while self.at < self.text.len() {
            if let Some(mark) = marks.next_if(|mark| mark.0 == self.at) {
                mark.0 = ids.len();
            }
            let id = self.id(&mut point, &mut decision);
            ids.push(id.ok_or("a log's ids out of form")?);
        }
        match marks.next() {
            Some(_) => Err("a log mark out of place"),
            None => Ok(ids),
        }
    }

    fn id(&mut self, point: &mut usize, decision: &mut usize) -> Option<usize> {
        let number = self.number()?;
        let rest = number / 4;
        Some(match number % 4 {
            0 => {
                *point = moved(*point, rest)?;
                4 * *point
            }
            1 => {
                *point = moved(*point, rest / 4)?;
                4 * (4 * *point + rest % 4) + 1
            }
            2 => {
                *decision = moved(*decision, rest)?;
                let key = self.number().filter(|key| *key < DECISION_KEYS)?;
                4 * (DECISION_KEYS * *decision + key) + 2
            }
            _ => number,
        })
    }

    /// The next number, in base 32, its lowest digit first. No process has one
    /// of more than ten digits.
    fn number(&mut self) -> Option<usize> {
        let mut number = 0;
        for (place, byte) in self.text[self.at..].iter().take(10).enumerate() {
            match byte {
                b']'..=b'|' => number |= usize::from(byte - b']') << (5 * place),
                b'#'..=b'B' => {
                    self.at += place + 1;
                    return Some(number | usize::from(byte - b'#') << (5 * place));
                }
                _ => return None,
            }
        }
        None
    }
}

/// Where `distance` leads from `place`: 0, 1, 2 and 3 are 0, -1, 1 and -2.
fn moved(place: usize, distance: usize) -> Option<usize> {
    let half = distance / 2;
    let moved = match distance % 2 {
        0 => place + half,
        _ => place.checked_sub(half + 1)?,
    };
    // What is made of it stays in 64 bits.
    (moved < 1 << 48).then_some(moved)
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LogContext {
    #[serde(default)]
    phase_id: Option<String>,
    #[serde(default)]
    request: Option<u64>,
}

/// A journal's line for one turn of the process that writes it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerLogLine {
    log: ProbeLog,
}

/// Four for each vector of a decision of six conditions, the widest a module
/// numbers the vectors of. A key is `2 * encoded + outcome`, where `encoded`
/// is the conditions in base three, the first lowest (0 not evaluated, 1
/// false, 2 true), under a leading 1.
const DECISION_KEYS: usize = 4 * 3usize.pow(6);

/// The modules of a log by the numbers their points have, and their decisions:
/// the first, how many, and the module's index.
struct NumberedModules<'a> {
    modules: &'a [LogModule],
    points: Vec<(usize, usize, usize)>,
    decisions: Vec<(usize, usize, usize)>,
}

impl<'a> NumberedModules<'a> {
    fn new(modules: &'a [LogModule]) -> Self {
        let table = |numbers: fn(&LogModule) -> (usize, usize)| {
            let mut table = modules
                .iter()
                .map(numbers)
                .enumerate()
                .map(|(at, (first, count))| (first, count, at))
                .collect::<Vec<_>>();
            // One with none is before the module that begins at the same number.
            table.sort_unstable();
            table
        };
        Self {
            modules,
            points: table(|module| (module.1, module.2)),
            decisions: table(|module| (module.3, module.4)),
        }
    }

    /// The module a number is of, and which of its points or decisions it
    /// names, if it is of one.
    fn place(&self, number: usize) -> Option<(usize, usize)> {
        let rest = number / 4;
        let (table, at) = match number % 4 {
            0 => (&self.points, rest),
            1 => (&self.points, rest / 4),
            2 if conditions((rest % DECISION_KEYS / 2) as u64, |_| {}) => {
                (&self.decisions, rest / DECISION_KEYS)
            }
            _ => return None,
        };
        let before = table.partition_point(|&(first, ..)| first <= at);
        let &(first, count, module) = table[..before].last()?;
        let place = at - first;
        (place < count).then_some((module, place))
    }

    /// The probe of a number that is not one of the log's own.
    fn probe(&self, number: usize) -> Option<ServerProbe> {
        let (module, place) = self.place(number)?;
        let named = |kind: char| Some(format!("~{kind}{}.{place}", self.modules[module].0));
        let rest = number / 4;
        Some(match number % 4 {
            0 => ServerProbe {
                record_type: "hit".into(),
                vector: None,
                id: named('p'),
                outcome: None,
            },
            1 => ServerProbe {
                record_type: "logical".into(),
                vector: None,
                id: named('p'),
                outcome: Some(SELECTIONS[rest % 4].0.into()),
            },
            _ => {
                let key = rest % DECISION_KEYS;
                let mut values = Vec::new();
                conditions((key / 2) as u64, |value| values.push(value));
                ServerProbe {
                    record_type: "decision".into(),
                    vector: Some(McdcVector {
                        values,
                        outcome: key % 2 == 1,
                    }),
                    id: named('d'),
                    outcome: None,
                }
            }
        })
    }
}

impl ProbeLog {
    /// Each mark's context and time since the one before, with the numbers
    /// up to the next mark. The first is at the first number, and each of
    /// the others later than the one before it, at a number.
    fn each_mark(
        &self,
        mut mark: impl FnMut(&LogContext, i64, &[usize]) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if !self.ids.is_empty() && self.marks.first().is_none_or(|first| first.0 != 0) {
            return Err("a log without a first mark");
        }
        for (index, &(start, context, later)) in self.marks.iter().enumerate() {
            let end = self
                .marks
                .get(index + 1)
                .map_or(self.ids.len(), |next| next.0);
            let context = self.contexts.get(context).ok_or("unknown log context")?;
            let ids = self
                .ids
                .get(start..end)
                .filter(|ids| !ids.is_empty())
                .ok_or("a log mark out of place")?;
            mark(context, later, ids)?;
        }
        Ok(())
    }

    /// Refuses what [`Self::read`] does, making none of its records.
    fn check(&self) -> Result<(), &'static str> {
        let modules = NumberedModules::new(&self.modules);
        let known = |&id: &usize| match id % 4 {
            3 => id / 4 < self.probes.len(),
            _ => modules.place(id).is_some(),
        };
        self.each_mark(|_, _, ids| {
            if ids.iter().all(known) {
                Ok(())
            } else {
                Err("unknown log probe")
            }
        })
    }

    /// Whether its test reached a point or a decision, of a log found whole:
    /// which way a selection went is neither.
    fn observed(&self) -> bool {
        self.ids.iter().any(|&id| match id % 4 {
            1 => false,
            3 => self.probes[id / 4].record_type != "logical",
            _ => true,
        })
    }

    /// The snapshot of the test whose log it is: each hit and each vector is
    /// an event, and the snapshot has each once, as it does what each
    /// selection gave, in the order they were first seen.
    fn into_snapshot(self) -> Result<RuntimeSnapshot, &'static str> {
        /// Which of `held` is the one of `id`: the last, by `new`, if it is
        /// the first of its id.
        fn of_id<'a, 'id, S>(
            held: &'a mut Vec<S>,
            places: &mut FastMap<&'id str, usize>,
            id: &'id str,
            new: impl FnOnce(String) -> S,
        ) -> &'a mut S {
            let place = *places.entry(id).or_insert_with(|| {
                held.push(new(id.to_owned()));
                held.len() - 1
            });
            &mut held[place]
        }
        let mut records = Vec::new();
        self.read(&None, &mut records)?;
        let mut snapshot = RuntimeSnapshot::default();
        let (mut decisions, mut logicals) = (FastMap::default(), FastMap::default());
        let mut seen = crate::interned::FastSet::default();
        let kept = records.iter().flat_map(|record| {
            let kept = record.probe.of_test();
            kept.map(|(id, kept)| (record, id, kept))
        });
        for (record, id, kept) in kept {
            let first = seen.insert(std::sync::Arc::as_ptr(&record.probe));
            let vector = match kept {
                Kept::Hit => {
                    if first {
                        snapshot.hits.edit(|names| names.push(id.to_owned()));
                    }
                    None
                }
                Kept::Vector(vector) => {
                    if first {
                        let vectors = Vec::new();
                        of_id(&mut snapshot.decisions, &mut decisions, id, |id| {
                            DecisionSnapshot { id, vectors }
                        })
                        .vectors
                        .push(vector.clone());
                    }
                    Some(vector)
                }
                Kept::Selection(gave) => {
                    if first {
                        let vectors = Vec::new();
                        of_id(&mut snapshot.logicals, &mut logicals, id, |id| {
                            LogicalSnapshot { id, vectors }
                        })
                        .vectors
                        .push(gave);
                    }
                    continue;
                }
            };
            snapshot.events.push(
                EventAt {
                    event_type: &record.record_type,
                    id,
                    vector,
                    timestamp_ms: record.context.timestamp_ms.unwrap_or_default(),
                    phase_id: record.context.phase_id.as_deref(),
                    environment: "server",
                }
                .into(),
            );
        }
        Ok(snapshot)
    }

    /// Adds its records, of the attempt `scope` if of one: a probe seen in
    /// several contexts is described once.
    fn read(
        mut self,
        scope: &Option<std::sync::Arc<ExecutionScope>>,
        records: &mut Vec<ServerRecord>,
    ) -> Result<(), &'static str> {
        let mut described = std::mem::take(&mut self.probes)
            .into_iter()
            .enumerate()
            .map(|(index, probe)| (4 * index + 3, std::sync::Arc::new(probe)))
            .collect::<FastMap<usize, _>>();
        let modules = NumberedModules::new(&self.modules);
        let mut time = 0i64;
        records.reserve(self.ids.len());
        self.each_mark(|at, later, ids| {
            time = time.saturating_add(later);
            let context = std::sync::Arc::new(ServerContext {
                scope: scope.clone(),
                phase_id: at.phase_id.clone(),
                timestamp_ms: Some(time),
                request: at.request,
            });
            ids.iter().try_for_each(|&id| {
                let probe = match described.entry(id) {
                    Entry::Occupied(probe) => probe.get().clone(),
                    Entry::Vacant(place) => {
                        let probe = modules.probe(id).ok_or("unknown log probe")?;
                        place.insert(probe.into()).clone()
                    }
                };
                records.push(ServerRecord {
                    probe,
                    context: context.clone(),
                });
                Ok(())
            })
        })
    }
}

impl InlineAttempt {
    /// `of` is the scope its result has.
    fn into_records(self, of: &Option<ExecutionScope>) -> Result<Vec<ServerRecord>, &'static str> {
        let scope = self.scope.or_else(|| of.clone()).map(std::sync::Arc::new);
        let mut records = Vec::with_capacity(
            1 + self.log.ids.len()
                + self
                    .blocks
                    .iter()
                    .flat_map(|b| &b.rows)
                    .map(|(_, _, ids)| ids.len())
                    .sum::<usize>(),
        );
        records.push(ServerRecord {
            probe: ServerProbe {
                record_type: "inline-values".into(),
                vector: None,
                id: None,
                outcome: None,
            }
            .into(),
            context: ServerContext {
                scope: scope.clone(),
                phase_id: None,
                timestamp_ms: None,
                request: None,
            }
            .into(),
        });
        let mut unique = crate::interned::FastSet::<std::sync::Arc<ServerProbe>>::default();
        for block in self.blocks {
            let probes: Vec<_> = block
                .probes
                .into_iter()
                .map(|probe| {
                    if let Some(previous) = unique.get(&probe) {
                        return previous.clone();
                    }
                    let shared = std::sync::Arc::new(probe);
                    unique.insert(shared.clone());
                    shared
                })
                .collect();
            for (phase, time, ids) in block.rows {
                let phase_id = block
                    .phases
                    .get(phase)
                    .ok_or("unknown inline server phase")?
                    .clone();
                let context = std::sync::Arc::new(ServerContext {
                    scope: scope.clone(),
                    phase_id,
                    timestamp_ms: Some(time),
                    request: None,
                });
                for id in ids {
                    let probe = probes.get(id).ok_or("unknown inline server probe")?.clone();
                    records.push(ServerRecord {
                        probe,
                        context: context.clone(),
                    });
                }
            }
        }
        self.log.read(&scope, &mut records)?;
        Ok(records)
    }
}

// The JavaScript writer can also refer to the preceding scope within
// one result. A standalone server journal never accepts that reference.
#[cfg(test)]
fn inline_server_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    struct InlineScope;
    impl schemars::JsonSchema for InlineScope {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "InlineScope".into()
        }
        fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
            schemars::json_schema!({
                "anyOf": [generator.subschema_for::<ExecutionScope>(), {"const": "previous"}]
            })
        }
    }
    if generator.contract().is_deserialize() {
        schemars::json_schema!({
            "anyOf": [generator.subschema_for::<Vec<ServerRecordWire<InlineScope>>>(), generator.subschema_for::<InlineAttempt>()]
        })
    } else {
        generator.subschema_for::<Vec<ServerRecord>>()
    }
}

/// What a test's process recorded, as its result has it.
enum InlineWork {
    Attempt(Box<InlineAttempt>),
    Records(Vec<ServerRecord>),
}

impl Default for InlineWork {
    fn default() -> Self {
        Self::Records(Vec::new())
    }
}

/// What a reader of results makes of what a test's process recorded, in the
/// scope `of`.
pub(crate) trait ServerWork: Sized {
    fn of_attempt(
        attempt: InlineAttempt,
        of: &Option<ExecutionScope>,
    ) -> Result<Self, &'static str>;
    fn of_records(records: Vec<ServerRecord>) -> Self;
}

impl ServerWork for Vec<ServerRecord> {
    fn of_attempt(
        attempt: InlineAttempt,
        of: &Option<ExecutionScope>,
    ) -> Result<Self, &'static str> {
        attempt.into_records(of)
    }
    fn of_records(records: Self) -> Self {
        records
    }
}

impl ServerWork for Checked {
    fn of_attempt(
        attempt: InlineAttempt,
        of: &Option<ExecutionScope>,
    ) -> Result<Self, &'static str> {
        if attempt.blocks.is_empty() {
            attempt.log.check()?;
        } else {
            attempt.into_records(of)?;
        }
        Ok(Self { observed: true })
    }
    fn of_records(records: Vec<ServerRecord>) -> Self {
        Self {
            observed: !records.is_empty(),
        }
    }
}

/// A test can repeat its entire scope on every hit. Share equal scopes
/// as the records arrive. Replacing them after the whole test is parsed
/// leaves the tiny, long-lived hit ids between millions of freed strings.
fn server_work<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<InlineWork, D::Error> {
    struct Work;
    impl<'de> serde::de::Visitor<'de> for Work {
        type Value = InlineWork;
        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
            out.write_str("an array of server records or a local attempt")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            let map = serde::de::value::MapAccessDeserializer::new(map);
            Deserialize::deserialize(map).map(InlineWork::Attempt)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut records = Vec::new();
            let mut previous = None::<std::sync::Arc<ServerContext>>;
            // The scope is often three quarters of an inline event. Parse
            // and validate it once per distinct spelling, within this test.
            type Scope = Box<serde_json::value::RawValue>;
            let mut cached = None::<(Scope, std::sync::Arc<ExecutionScope>)>;
            let mut read_scope = |text: Scope| {
                if let Some((prior, scope)) = &cached
                    && prior.get() == text.get()
                {
                    return Ok(scope.clone());
                }
                let scope = std::sync::Arc::new(
                    serde_json::from_str::<ExecutionScope>(text.get())
                        .map_err(serde::de::Error::custom)?,
                );
                cached = Some((text, scope.clone()));
                Ok(scope)
            };
            while let Some(wire) = seq.next_element::<ServerRecordWire<Scope>>()? {
                let mut record = wire.finish(
                    |text| {
                        if text.get() == r#""previous""# {
                            previous
                                .as_ref()
                                .and_then(|last| last.scope.clone())
                                .ok_or_else(|| {
                                    <A::Error as serde::de::Error>::custom(
                                        "server record refers to a missing previous scope",
                                    )
                                })
                        } else {
                            read_scope(text)
                        }
                    },
                    serde::de::Error::custom,
                )?;
                if let Some(last) = &previous
                    && record.context == *last
                {
                    record.context = last.clone();
                }
                previous = Some(record.context.clone());
                records.push(record);
            }
            records.shrink_to_fit();
            Ok(InlineWork::Records(records))
        }
    }
    deserializer.deserialize_any(Work)
}

fn default_test_role() -> String {
    "test".into()
}

fn default_attribution() -> String {
    ATTRIBUTION_EXACT.into()
}

/// This test's coverage is its own: what it reached was credited to it.
pub const ATTRIBUTION_EXACT: &str = "exact";

/// This test ran, and what it reached was recorded against the run rather than
/// against it. Its own reach is unknown, and bounded above by the run's.
pub const ATTRIBUTION_RUN_WIDE: &str = "run-wide";

/// What this test is recorded as reaching is really its own, and is not all of
/// it: a lower bound, with the run's coverage as the upper one.
///
/// Ruby records a line against the first test that reaches it and never again,
/// which is what makes its collection cheap. Every later test that runs the
/// same line is recorded as having reached nothing there -- so a test's hits
/// prove what it ran and its silence proves nothing.
pub const ATTRIBUTION_PARTIAL: &str = "partial";

/// Exact, and credited besides with server work that no request named: work
/// an app server did while this test, and no other, was running -- a webhook
/// a mock server sends, a job the test set off. Credited by the time it ran.
///
/// What the test is recorded as reaching is still all its own work, so its
/// silence still means it did not run the code; the credited work may in
/// rare cases be another test's, finished late, which adds to this test's
/// reach and never hides any of it.
pub const ATTRIBUTION_BY_TIME: &str = "by-time";

/// What work no test was credited with keeps of its request's number: that
/// it was done for a request, sent while no test was running (a web server's
/// readiness check, work between tests).
pub(crate) const REQUEST_OUTSIDE_TESTS: u64 = 0;

/// What work no test was credited with keeps of its request's number: that
/// it was done for a request that named no test, sent while a test was
/// running (several at once, or one whose phases do not cover it). A test
/// may have sent it from a client that carries no test's name (`curl` in a
/// child process, a tool or language the runtime does not reach), so a
/// mutant switched on per request never reaches it: strong mutation starts
/// the server with such a mutant switched on (`strong_plan`).
pub(crate) const REQUEST_DURING_TESTS: u64 = 1;

/// Server work for a request that named no test -- a webhook a mock server
/// sends -- done while one test, and only one, was running is that test's,
/// credited by the time it ran. Where tests ran at once, or none was
/// running (start-up, between tests), it stays no test's, and is returned;
/// its request number says which ([`REQUEST_DURING_TESTS`],
/// [`REQUEST_OUTSIDE_TESTS`]).
///
/// A test's time is from its first phase to the end of its last: what it did
/// is known to fall inside, and work after it is left alone rather than
/// guessed at. Whether any test was running is judged by each test's whole
/// span where it has one, from its start to its end.
fn credit_by_time(
    raw_results: &mut [RawTestResult],
    processes: Vec<Vec<ServerRecord>>,
) -> Vec<ServerRecord> {
    let windows = raw_results
        .iter()
        .enumerate()
        .filter(|(_, raw)| raw.role != "background")
        .filter_map(|(index, raw)| {
            let start = raw.phases.iter().map(|phase| phase.started_at_ms).min()?;
            // Phases there are, as `start` says.
            let end = raw
                .phases
                .iter()
                .map(|phase| phase.ended_at_ms.unwrap_or(phase.started_at_ms))
                .max()
                .expect("a test with a phase's start has its end");
            let attempt = raw.scope.as_ref().map(|scope| scope.attempt_id.clone());
            Some((index, start, end, attempt))
        })
        .collect::<Vec<_>>();
    // Each test's whole time: its span, or its phases where it has none.
    let running = raw_results
        .iter()
        .filter(|raw| raw.role != "background")
        .filter_map(|raw| {
            let attempt = raw.scope.as_ref().map(|scope| scope.attempt_id.clone());
            raw.span
                .map(|[start, end]| (start, end, attempt.clone()))
                .or_else(|| {
                    let start = raw.phases.iter().map(|phase| phase.started_at_ms).min()?;
                    // Phases there are, as `start` says.
                    let end = raw
                        .phases
                        .iter()
                        .map(|phase| phase.ended_at_ms.unwrap_or(phase.started_at_ms))
                        .max()
                        .expect("a test with a phase's start has its end");
                    Some((start, end, attempt))
                })
        })
        .collect::<Vec<_>>();
    // The attempts each process served a request naming.
    let served_by = processes
        .iter()
        .map(|records| {
            records
                .iter()
                .filter(|record| record.record_type == "served")
                .filter_map(|record| record.id.clone())
                .collect::<std::collections::HashSet<_>>()
        })
        .collect::<Vec<_>>();
    let served_anywhere = served_by
        .iter()
        .flatten()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut work = Vec::new();
    for (records, served) in processes.into_iter().zip(served_by) {
        // The tests whose time says whether a request this process served
        // naming no test came while a test ran: those it served a request
        // of, and those no process did (a test that only sends what carries
        // no name, `curl`). Another server's tests are not this one's: a
        // harness that starts a server a slot, each as the slot begins,
        // checks each new one is ready while the others' tests run.
        let during_tests = |at: i64| {
            running.iter().any(|(start, end, attempt)| {
                *start <= at
                    && at <= *end
                    && (served.is_empty()
                        || attempt
                            .as_ref()
                            .is_none_or(|id| served.contains(id) || !served_anywhere.contains(id)))
            })
        };
        // The attempts this process served a request naming, and among those
        // alone, where it served any: with a server per worker, the worker's
        // test, whatever the other workers ran meanwhile. A process that
        // served none -- one only an unmeasured mock calls -- is judged
        // against every test running.
        // A writer with no timed requests needs no search over the
        // suite. All its probes in one millisecond see the same windows.
        let candidates = std::cell::LazyCell::new(|| {
            windows
                .iter()
                .filter(|(_, _, _, attempt)| {
                    served.is_empty() || attempt.as_ref().is_some_and(|id| served.contains(id))
                })
                .collect::<Vec<_>>()
        });
        let mut moments = FastMap::default();
        // The process's note that it records values goes with its work to
        // each test given some, and stays with what is no test's.
        let values = records
            .iter()
            .find(|record| record.record_type == SERVER_VALUES_RECORD)
            .cloned();
        let mut owners = BTreeSet::new();
        for record in records
            .into_iter()
            .filter(|record| record.record_type != "served")
        {
            let (owner, during) = record
                .context
                .request
                .and(record.context.timestamp_ms)
                .map(|at| {
                    *moments.entry(at).or_insert_with(|| {
                        let mut running = candidates
                            .iter()
                            .filter(|(_, start, end, _)| *start <= at && at <= *end);
                        let owner = running
                            .next()
                            .and_then(|only| running.next().is_none().then_some(only.0));
                        (owner, owner.is_none() && during_tests(at))
                    })
                })
                .unwrap_or_default();
            owners.extend(owner);
            work.push((owner, record, during));
        }
        if let Some(values) = values {
            work.extend(
                owners
                    .into_iter()
                    .map(|owner| (Some(owner), values.clone(), false)),
            );
        }
    }
    let mut unattributed = Vec::new();
    // A request's work appears once per request; what stays no test's is
    // counted once.
    let mut kept = crate::interned::FastSet::default();
    for (owner, record, during) in work {
        match owner {
            Some(index) => {
                let raw = &mut raw_results[index];
                raw.attribution = least_exact(&raw.attribution, ATTRIBUTION_BY_TIME);
                raw.server.push(record);
            }
            None => {
                // Which request it was is left out, so a request's work is
                // counted once; that it was a request's is kept, and whether
                // a test was running then: strong mutation switches a
                // request's mutant per request, and start-up work, or a
                // request a test may have sent without its name, only by
                // starting the server with it.
                let mut record = record;
                std::sync::Arc::make_mut(&mut record.context).request =
                    record.context.request.map(|_| {
                        if during {
                            REQUEST_DURING_TESTS
                        } else {
                            REQUEST_OUTSIDE_TESTS
                        }
                    });
                if kept.insert(record.clone()) {
                    unattributed.push(record);
                }
            }
        }
    }
    unattributed
}

/// Of two attributions for one test, the one that claims less.
fn least_exact(left: &str, right: &str) -> String {
    let rank = |attribution: &str| match attribution {
        ATTRIBUTION_RUN_WIDE => 3,
        ATTRIBUTION_PARTIAL => 2,
        ATTRIBUTION_BY_TIME => 1,
        _ => 0,
    };
    if rank(right) > rank(left) {
        right.to_owned()
    } else {
        left.to_owned()
    }
}

/// Whether what this test is recorded as reaching is its own.
///
/// True for `exact` and for `partial`: both record real coverage of this
/// test's, and a union over them is a union of things that happened. False
/// only where the coverage went to the run instead, and counting the test in a
/// percentage would divide by a test that contributes nothing.
pub fn coverage_is_its_own(attribution: &str) -> bool {
    attribution != ATTRIBUTION_RUN_WIDE
}

/// Whether this test's silence means it did not run the code.
///
/// Only `exact` earns that. Under `partial` a test that is recorded as
/// reaching nothing may have run the same lines as the test that was credited
/// with them, and under `run-wide` nothing was recorded at all -- so reading
/// an absence as proof is how a change to code a test exercised comes back as
/// "this test is unaffected".
pub fn coverage_is_complete(attribution: &str) -> bool {
    attribution == ATTRIBUTION_EXACT || attribution == ATTRIBUTION_BY_TIME || attribution.is_empty()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAttempt {
    pub retry: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_status: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageConfidence {
    pub level: String,
    pub setup_only: bool,
    pub background_only: bool,
    pub tests: IdList,
    pub runners: Vec<String>,
    pub kinds: Vec<String>,
    pub e2e: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorObservation {
    pub vector: McdcVector,
    pub tests: IdList,
    #[serde(skip_serializing_if = "IdList::is_empty")]
    pub phases: IdList,
    #[serde(skip_serializing_if = "IdList::is_empty")]
    pub explicit_phases: IdList,
    pub confidence: CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConditionResult {
    pub index: usize,
    pub source: String,
    pub covered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness: Option<[McdcVector; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness_tests: Option<[IdList; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionResult {
    pub meta: DecisionMeta,
    pub executed: bool,
    pub covered: bool,
    pub vectors: Vec<McdcVector>,
    pub vector_observations: Vec<VectorObservation>,
    pub conditions: Vec<ConditionResult>,
    pub tests: IdList,
    pub confidence: CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointResult {
    pub meta: PointMeta,
    pub covered: bool,
    #[serde(skip)]
    pub measured: bool,
    pub tests: IdList,
    pub phases: IdList,
    pub confidence: CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlternativeResult {
    pub id: String,
    pub label: String,
    pub covered: bool,
    pub tests: IdList,
    pub phases: IdList,
    pub confidence: CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchResult {
    pub meta: BranchMeta,
    pub covered: bool,
    pub alternatives: Vec<AlternativeResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct SourceLine {
    pub file: Id,
    pub line: usize,
}

/// One line's share of the points that sit on it, while the view is built.
#[derive(Debug, Default)]
struct LineAggregate {
    covered: bool,
    measured: bool,
    /// Numbers of the relation each is drawn from, in no order.
    tests: Vec<u32>,
    phases: Vec<u32>,
    has_action: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineResult {
    pub file: String,
    pub line: usize,
    pub covered: bool,
    /// False when every obligation on this line was declined, which keeps the
    /// line addressable while leaving it out of the covered/total counts. Not
    /// serialized: it decides a total, it is not a fact about the line worth
    /// publishing, and the limitation records already say why.
    #[serde(skip)]
    pub measured: bool,
    pub tests: IdList,
    pub runners: Vec<String>,
    pub kinds: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive_kind: Option<String>,
    pub phases: IdList,
    pub confidence: CoverageConfidence,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestDecisionResult {
    pub id: String,
    pub vectors: Vec<McdcVector>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCoverageResult {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub retries: Vec<usize>,
    pub attempts: Vec<TestAttempt>,
    pub outcome: String,
    pub provenance: TestProvenance,
    pub role: String,
    /// `exact`, or `run-wide` when the test ran but nothing can say what it
    /// reached. An empty `hits` means "reached nothing" only under `exact`.
    pub attribution: String,
    pub hits: Vec<Id>,
    pub decisions: Vec<TestDecisionResult>,
    pub lines: Vec<SourceLine>,
    /// How long the test ran under measurement, in milliseconds: each
    /// attempt's measured time, summed over its retries. None where the
    /// runner said no time. Published in `test-executions.json`, not in the
    /// report.
    #[serde(skip)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestFileResult {
    pub file: String,
    pub tests: Vec<String>,
    pub runners: Vec<String>,
    pub kinds: Vec<String>,
    pub lines: Vec<SourceLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseResult {
    #[serde(flatten)]
    pub phase: CoveragePhase,
    pub test: Id,
    pub hits: Vec<Id>,
    pub decisions: Vec<TestDecisionResult>,
    pub lines: Vec<SourceLine>,
    pub browser_events: usize,
    pub server_events: usize,
    pub explicit_events: usize,
    pub inferred_events: usize,
    pub explicit_browser_events: usize,
    pub inferred_browser_events: usize,
    pub explicit_server_events: usize,
    pub inferred_server_events: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionCoverage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    pub tests: usize,
    pub setups: usize,
    /// How many of `tests` have coverage of their own. The summary below is
    /// computed over exactly these: a test whose reach nothing can narrow
    /// contributes no hits, and counting it would report a suite that covers
    /// everything as covering nothing.
    pub attributed: usize,
    pub summary: CoverageSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageModel {
    pub language: String,
    pub name: String,
    pub completeness_meaning: String,
    pub measured: Vec<String>,
    pub not_measured: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageModelDeclaration {
    pub language: String,
    pub variant: String,
    pub name: String,
    pub completeness_meaning: String,
    pub measured: Vec<String>,
    pub not_measured: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedCoverageModel {
    pub schema_version: u32,
    pub language: String,
    pub variant: String,
    pub name: String,
    pub completeness_meaning: String,
    pub measured: Vec<String>,
    pub not_measured: Vec<String>,
}

impl PersistedCoverageModel {
    pub fn from_declaration(value: &CoverageModelDeclaration) -> Result<Self, &'static str> {
        let persisted = Self {
            schema_version: COVERAGE_MODEL_SCHEMA_VERSION,
            language: value.language.clone(),
            variant: value.variant.clone(),
            name: value.name.clone(),
            completeness_meaning: value.completeness_meaning.clone(),
            measured: value.measured.clone(),
            not_measured: value.not_measured.clone(),
        };
        persisted.clone().into_declaration()?;
        Ok(persisted)
    }

    fn into_declaration(self) -> Result<CoverageModelDeclaration, &'static str> {
        if self.schema_version != COVERAGE_MODEL_SCHEMA_VERSION {
            return Err("unsupported coverage model schema");
        }
        let valid_identifier = |value: &str| {
            (1..=supercov_contracts::COVERAGE_MODEL_MAX_IDENTIFIER_BYTES).contains(&value.len())
                && value.as_bytes()[0].is_ascii_lowercase()
                && value.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'+' | b'-')
                })
        };
        let valid_description = |value: &str| {
            !value.is_empty()
                && value.trim().len() == value.len()
                && value.len() <= supercov_contracts::COVERAGE_MODEL_MAX_DESCRIPTION_BYTES
                && !value.chars().any(char::is_control)
        };
        if !valid_identifier(&self.language)
            || !valid_identifier(&self.variant)
            || !valid_description(&self.name)
            || !valid_description(&self.completeness_meaning)
            || self.measured.is_empty()
            || self.measured.len() > supercov_contracts::COVERAGE_MODEL_MAX_SURFACES_PER_LIST
            || self.not_measured.len() > supercov_contracts::COVERAGE_MODEL_MAX_SURFACES_PER_LIST
            || self
                .measured
                .iter()
                .chain(&self.not_measured)
                .any(|item| !valid_description(item))
        {
            return Err("invalid coverage model declaration");
        }
        let measured = self.measured.iter().collect::<BTreeSet<_>>();
        let not_measured = self.not_measured.iter().collect::<BTreeSet<_>>();
        if measured.len() != self.measured.len()
            || not_measured.len() != self.not_measured.len()
            || !measured.is_disjoint(&not_measured)
        {
            return Err("invalid coverage model surface partition");
        }
        Ok(CoverageModelDeclaration {
            language: self.language,
            variant: self.variant,
            name: self.name,
            completeness_meaning: self.completeness_meaning,
            measured: self.measured,
            not_measured: self.not_measured,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageView {
    pub generated_at: String,
    pub variant: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<Value>,
    pub model: CoverageModel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<Value>,
    pub limitations: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<TransportStats>,
    pub summary: CoverageSummary,
    pub coverage_by_kind: Vec<DimensionCoverage>,
    pub coverage_by_runner: Vec<DimensionCoverage>,
    pub decisions: Vec<DecisionResult>,
    pub points: Vec<PointResult>,
    pub branches: Vec<BranchResult>,
    pub tests: Vec<TestCoverageResult>,
    pub test_files: Vec<TestFileResult>,
    pub phases: Vec<PhaseResult>,
    pub lines: Vec<LineResult>,
    /// Where each obligation the frontend declined to measure is: its file,
    /// the line it starts on and, for a decision, its condition, which can
    /// span lines. Declined obligations leave the results above, so this is
    /// what keeps a view of some lines (`on_lines`) exact about them.
    #[serde(skip)]
    pub unmeasured_sites: Vec<UnmeasuredSite>,
}

/// A declined obligation's place: see `CoverageView::unmeasured_sites`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmeasuredSite {
    pub file: String,
    pub line: usize,
    /// A decision's condition; `None` for any other obligation.
    pub decision: Option<String>,
}

impl CoverageView {
    /// This view kept to the obligations `holds` says are on some lines --
    /// given each one's file, the line it starts on and, for a decision, its
    /// condition -- and summarised again from what is kept: every kind
    /// counted exactly as the whole view counts it, the declined ones among
    /// them unmeasured. Tests, phases and the kind and runner rows are left
    /// out: nothing reads them from a view of some lines.
    pub fn on_lines(&self, holds: impl Fn(&str, usize, Option<&str>) -> bool) -> CoverageView {
        let decisions = self
            .decisions
            .iter()
            .filter(|decision| {
                holds(
                    &decision.meta.file,
                    decision.meta.line,
                    Some(&decision.meta.source),
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        let points = self
            .points
            .iter()
            .filter(|point| holds(&point.meta.file, point.meta.line, None))
            .cloned()
            .collect::<Vec<_>>();
        let branches = self
            .branches
            .iter()
            .filter(|branch| holds(&branch.meta.file, branch.meta.line, None))
            .cloned()
            .collect::<Vec<_>>();
        let lines = self
            .lines
            .iter()
            .filter(|line| holds(&line.file, line.line, None))
            .cloned()
            .collect::<Vec<_>>();
        let unmeasured_sites = self
            .unmeasured_sites
            .iter()
            .filter(|site| holds(&site.file, site.line, site.decision.as_deref()))
            .cloned()
            .collect::<Vec<_>>();
        let mut summary = summary_for_results(&decisions, &points, &branches, &lines, None)
            .expect("results the whole view summarised summarise in part");
        let measured = decisions.len() + points.len() + branches.len();
        if !unmeasured_sites.is_empty() {
            summary.unmeasured_obligations = Some(unmeasured_sites.len());
            summary.exact_fraction_pct =
                Some(measured as f64 * 100.0 / (measured + unmeasured_sites.len()) as f64);
        }
        summary.coverage_complete = self.summary.coverage_complete;
        summary.completeness_blocked = self.summary.completeness_blocked;
        CoverageView {
            generated_at: self.generated_at.clone(),
            variant: self.variant.clone(),
            scope: self.scope.clone(),
            model: self.model.clone(),
            integrity: self.integrity.clone(),
            limitations: self.limitations.clone(),
            transport: None,
            summary,
            coverage_by_kind: Vec::new(),
            coverage_by_runner: Vec::new(),
            decisions,
            points,
            branches,
            tests: Vec::new(),
            test_files: Vec::new(),
            phases: Vec::new(),
            lines,
            unmeasured_sites,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageFilters {
    pub passed: CoverageView,
    pub failed: CoverageView,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageReport {
    #[serde(flatten)]
    pub view: CoverageView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionResult>,
    pub filters: CoverageFilters,
    /// Each mutant the run listed, with its weak-mutation verdict from every
    /// test of the report; `None` when the run listed none. Beside coverage,
    /// never part of it.
    #[serde(skip)]
    pub mutation: Option<crate::coverage_index::MutationResults>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionResult {
    pub test_exit_code: Option<i32>,
    pub valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportStats {
    pub processes: usize,
    pub child_launches: usize,
    pub remote_launches: usize,
    pub workspace_capabilities: usize,
    /// Processes that ran the workspace without Supercov's settings -- in a
    /// container or VM it was mounted into -- and set themselves up from it.
    /// Their coverage counts for the run and is credited to no test.
    pub guest_processes: usize,
    pub scoped_server_records: usize,
    pub background_server_records: usize,
    pub corrupt_records: usize,
    pub corrupt_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(crate) enum ExecutionSafeArgument {
    Text(String),
    Digest(ExecutionArgumentDigest),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExecutionArgumentDigest {
    bytes: usize,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExecutionCommandSummary {
    #[serde(default)]
    executable: Option<ExecutionSafeArgument>,
    arguments: Vec<ExecutionSafeArgument>,
    argument_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    tag = "event",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum ExecutionTraceEvent {
    Process {
        at: String,
        pid: u32,
        ppid: u32,
        cwd: String,
        command: ExecutionCommandSummary,
        #[serde(default)]
        entrypoint: Option<String>,
    },
    ChildLaunch {
        at: String,
        pid: u32,
        ppid: u32,
        method: String,
        command: ExecutionSafeArgument,
    },
    /// A child a crash signal ended, or that exited non-zero; the
    /// JavaScript run names the crashes and the builds that failed.
    ChildExit {
        at: String,
        pid: u32,
        ppid: u32,
        #[serde(default)]
        child: Option<u32>,
        #[serde(default)]
        signal: Option<String>,
        #[serde(default)]
        code: Option<i64>,
        command: ExecutionSafeArgument,
        ran_ms: u64,
    },
    RemoteLaunch {
        at: String,
        pid: u32,
        ppid: u32,
        command: ExecutionCommandSummary,
        guest_root: String,
    },
    WorkspaceCapability {
        at: String,
        pid: u32,
        ppid: u32,
        host_root: String,
        guest_root: String,
        cache_identities: Vec<String>,
    },
    GuestProcess {
        at: String,
        pid: u32,
        ppid: u32,
        guest_root: String,
    },
}

impl ExecutionTraceEvent {
    fn kind(&self) -> &'static str {
        match self {
            Self::Process { .. } => "process",
            Self::ChildLaunch { .. } => "child-launch",
            Self::ChildExit { .. } => "child-exit",
            Self::RemoteLaunch { .. } => "remote-launch",
            Self::WorkspaceCapability { .. } => "workspace-capability",
            Self::GuestProcess { .. } => "guest-process",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageReportRequest {
    pub run_id: String,
    pub manifest: CoverageManifest,
    pub raw_results: Vec<RawTestResult>,
    pub generated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_model: Option<CoverageModelDeclaration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_exit_code")]
    pub test_exit_code: ExitCodeInput,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveReportRequest {
    pub archive_path: PathBuf,
    pub run_id: String,
    pub generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_exit_code")]
    pub test_exit_code: ExitCodeInput,
    /// Only the coverage of the tests this names, when it names any.
    #[serde(skip)]
    pub test_filter: Option<TestFilter>,
}

/// Tests picked by a tag, a title or a file, for the coverage of those tests
/// alone, read from a run already measured. Any value of one kind of
/// criterion picks a test; every kind given must pick it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestFilter {
    /// Tags, with or without the `@`, in any case.
    pub tags: Vec<String>,
    /// Text the test's full name contains, in any case.
    pub titles: Vec<String>,
    /// Test files, or directories that hold them, from the project root.
    pub files: Vec<String>,
    /// A test kind and a runner, for a reader with no index to project them:
    /// a query's index already holds coverage by kind and by runner.
    pub kind: Option<String>,
    pub runner: Option<String>,
}

/// Whether a test passes one criterion's values: one of the values it names
/// matches, and none it excludes with a leading `!` does (`--tag '!api'`, as
/// ripgrep's `-g '!*.js'`). With only exclusions, every other test passes.
fn picks(values: &[String], matches: impl Fn(&str) -> bool) -> bool {
    let (excluded, wanted): (Vec<&str>, Vec<&str>) = values
        .iter()
        .map(String::as_str)
        .partition(|value| value.starts_with('!'));
    (wanted.is_empty() || wanted.iter().any(|value| matches(value)))
        && !excluded.iter().any(|value| matches(&value[1..]))
}

impl TestFilter {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.titles.is_empty()
            && self.files.is_empty()
            && self.kind.is_none()
            && self.runner.is_none()
    }

    pub fn matches(
        &self,
        name: &str,
        title: Option<&str>,
        file: Option<&str>,
        provenance: &TestProvenance,
    ) -> bool {
        let kinded = self
            .kind
            .as_ref()
            .is_none_or(|kind| provenance.kind == *kind)
            && self
                .runner
                .as_ref()
                .is_none_or(|runner| provenance.runner == *runner);
        let tags = &provenance.tags;
        let tag = |value: &str| value.trim_start_matches('@').to_lowercase();
        let tagged = picks(&self.tags, |wanted| {
            tags.iter().any(|carried| tag(carried) == tag(wanted))
        });
        // The full name, and the title where the name is only a position
        // (`spec/cart_spec.rb[1:2]`, with "Cart adds an item" its title).
        let name = name.to_lowercase();
        let title = title.map(str::to_lowercase).unwrap_or_default();
        let titled = picks(&self.titles, |wanted| {
            let wanted = wanted.to_lowercase();
            name.contains(&wanted) || title.contains(&wanted)
        });
        let file = file.map(|file| file.trim_start_matches("./"));
        let filed = picks(&self.files, |wanted| {
            let wanted = wanted.trim_start_matches("./").trim_end_matches('/');
            file.is_some_and(|file| {
                file == wanted
                    || file
                        .strip_prefix(wanted)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        });
        kinded && tagged && titled && filed
    }

    /// The filter in words, as `--tag api --title checkout`.
    pub fn describe(&self) -> String {
        let mut words = Vec::new();
        for (flag, value) in [("--kind", &self.kind), ("--runner", &self.runner)] {
            if let Some(value) = value {
                words.push(format!("{flag} {value}"));
            }
        }
        for (flag, values) in [
            ("--tag", &self.tags),
            ("--title", &self.titles),
            ("--test-file", &self.files),
        ] {
            for value in values {
                words.push(format!("{flag} {value}"));
            }
        }
        words.join(" ")
    }

    /// The tests the filter picks, with the setup that ran in their files;
    /// what ran outside any test is no picked test's.
    fn select(&self, raw_results: Vec<RawTestResult>) -> Result<Vec<RawTestResult>, ReportError> {
        let picked = |raw: &RawTestResult| {
            raw.role == "test"
                && self.matches(
                    &raw.test,
                    raw.title.as_deref(),
                    raw.test_file.as_deref(),
                    &raw.provenance,
                )
        };
        let files = raw_results
            .iter()
            .filter(|raw| picked(raw))
            .filter_map(|raw| raw.test_file.clone())
            .collect::<BTreeSet<_>>();
        if !raw_results.iter().any(picked) {
            return Err(ReportError::NoTestMatches(self.describe()));
        }
        Ok(raw_results
            .into_iter()
            .filter(|raw| {
                picked(raw)
                    || (raw.role == "setup"
                        && raw
                            .test_file
                            .as_ref()
                            .is_some_and(|file| files.contains(file)))
            })
            .collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExitCodeInput {
    #[default]
    Missing,
    Present(Option<i32>),
}

fn deserialize_exit_code<'de, D>(deserializer: D) -> Result<ExitCodeInput, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i32>::deserialize(deserializer).map(ExitCodeInput::Present)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportError {
    Analysis(AnalysisError),
    DecisionAnalysis {
        decision_id: String,
        error: AnalysisError,
    },
    InvalidEvent(String),
    InvalidServerRecord(String),
    InvalidArchive(String),
    InvalidJson {
        path: String,
        reason: String,
    },
    ScopeMismatch {
        expected: String,
        actual: String,
    },
    NoEvidence(String),
    /// No test of the run is one the filter names.
    NoTestMatches(String),
}

impl From<AnalysisError> for ReportError {
    fn from(value: AnalysisError) -> Self {
        Self::Analysis(value)
    }
}

#[derive(Clone, Default)]
struct OrderedVectors {
    values: Vec<McdcVector>,
    // Most test/decision pairs have just one vector. Only wide
    // decisions need a second copy for constant-time lookup.
    many: Option<Box<crate::interned::FastSet<McdcVector>>>,
}

impl OrderedVectors {
    fn insert(&mut self, vector: &McdcVector) {
        let fresh = if self.values.len() < 8 {
            !self.values.contains(vector)
        } else {
            self.many
                .get_or_insert_with(|| Box::new(self.values.iter().cloned().collect()))
                .insert(vector.clone())
        };
        if fresh {
            if self.values.is_empty() {
                self.values.reserve_exact(1);
            }
            self.values.push(vector.clone());
        }
    }
}

#[derive(Clone)]
struct MutableObservation {
    vector: McdcVector,
    /// Numbers of the view's test, phase and explicit phase relations, as
    /// they arrive: sorted and made unique when the view is written.
    tests: Vec<u32>,
    phases: Vec<u32>,
    explicit_phases: Vec<u32>,
}

#[derive(Clone)]
struct MutableTest {
    id: String,
    name: String,
    file: Option<String>,
    title: Option<String>,
    retries: BTreeSet<usize>,
    attempts: Attempts,
    /// Each attempt's measured time, by retry: the longest of its records',
    /// since Playwright gives one attempt two records.
    durations: BTreeMap<usize, u64>,
    provenance: TestProvenance,
    role: String,
    attribution: String,
    /// Hit numbers as they arrive, repeats included: sorted and made unique
    /// once, when the view is written.
    hits: Vec<u32>,
    /// By the decision's slot (`decision_indexes`): put in id order when the
    /// view is written.
    decisions: FastMap<usize, OrderedVectors>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct PhaseSummary<P> {
    pub phase: P,
    pub test: Id,
    pub lines: usize,
    pub vectors: usize,
    pub events: [usize; 4],
}

pub(crate) type PhaseRow<'a> = PhaseSummary<&'a CoveragePhase>;

#[derive(Clone)]
struct MutablePhase<'r> {
    phase: &'r CoveragePhase,
    test: Id,
    hits: Vec<u32>,
    decisions: PhaseVectors<'r>,
    browser_events: usize,
    server_events: usize,
    explicit_events: usize,
    inferred_events: usize,
    explicit_browser_events: usize,
    inferred_browser_events: usize,
    explicit_server_events: usize,
    inferred_server_events: usize,
}

fn sorted<T: Clone + Ord>(values: &BTreeSet<T>) -> Vec<T> {
    values.iter().cloned().collect()
}

/// What one record of a test says of how it went.
pub(crate) struct Told<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) role: &'a str,
    pub(crate) retry: Option<usize>,
    pub(crate) status: Option<&'a str>,
    pub(crate) expected_status: Option<&'a str>,
    pub(crate) flaky: bool,
}

impl<S, B, V> TestResultRecord<S, B, V> {
    pub(crate) fn told(&self) -> Told<'_> {
        Told {
            id: raw_test_id(self),
            name: &self.test,
            role: &self.role,
            retry: self.retry,
            status: self.status.as_deref(),
            expected_status: self.expected_status.as_deref(),
            flaky: self.flaky,
        }
    }
}

/// A test's attempts by retry, as its records say them one after another.
#[derive(Clone, Default)]
struct Attempts {
    by_retry: BTreeMap<usize, TestAttempt>,
    unstarted: bool,
    runner_reported_flaky: bool,
}

impl Attempts {
    fn record(&mut self, said: &Told<'_>) {
        self.unstarted |= said.status == Some("unstarted");
        self.runner_reported_flaky |= said.flaky;
        let (Some(retry), Some(said_status)) = (said.retry, said.status) else {
            return;
        };
        let previous = self.by_retry.get(&retry);
        // A later record does not pass an attempt an earlier one failed: the
        // same tests run twice under one identity fail if either execution did.
        let stays =
            said_status == "unknown" || previous.is_some_and(|attempt| attempt.status == "failed");
        let status = previous.filter(|_| stays);
        let status = status
            .map_or(said_status, |attempt| &attempt.status)
            .to_owned();
        let expected_status = said
            .expected_status
            .or_else(|| previous.and_then(|attempt| attempt.expected_status.as_deref()));
        let expected_status = expected_status.map(str::to_owned);
        self.by_retry.insert(
            retry,
            TestAttempt {
                retry,
                status,
                expected_status,
            },
        );
    }

    /// How the test went: as its last attempt did, unless that passed after
    /// one that had not.
    fn outcome(&self) -> &str {
        let mut attempts = self.by_retry.values().map(effective_attempt_status);
        let Some(last) = attempts.next_back() else {
            return if self.unstarted {
                "unstarted"
            } else {
                "unknown"
            };
        };
        if last == "passed" && (self.runner_reported_flaky || attempts.any(|it| it != "passed")) {
            "flaky"
        } else {
            last
        }
    }
}

/// The names of the tests that failed, in order, as a run's view has them.
/// None where the records are of no test. Worked out from the records alone:
/// the run that is told of its failures has not been analysed yet.
pub(crate) fn failed_tests<'r>(records: impl Iterator<Item = Told<'r>>) -> Option<Vec<String>> {
    let mut tests = FastMap::<&str, (&str, &str, Attempts)>::default();
    for said in records {
        let test = tests.entry(said.id);
        let (_, _, attempts) = test.or_insert((said.name, said.role, Attempts::default()));
        attempts.record(&said);
    }
    let tests = tests.into_values().filter(|(_, role, _)| *role == "test");
    let mut tests = tests.peekable();
    tests.peek()?;
    let failed = tests.filter(|(_, _, test)| matches!(test.outcome(), "failed" | "timedOut"));
    let mut failed = failed.map(|(name, ..)| name.to_owned()).collect::<Vec<_>>();
    failed.sort_unstable();
    Some(failed)
}

fn effective_attempt_status(attempt: &TestAttempt) -> &str {
    if attempt.expected_status.as_deref() == Some("failed") {
        match attempt.status.as_str() {
            "failed" => "passed",
            "passed" => "failed",
            status => status,
        }
    } else {
        attempt.status.as_str()
    }
}

/// How long a result's attempt ran: the runner's time, or, for a runner
/// that says none (Playwright), its first and last moment.
fn attempt_ms<S, B, V>(raw: &TestResultRecord<S, B, V>) -> Option<u64> {
    raw.duration_ms.or_else(|| {
        raw.span
            .and_then(|[start, end]| u64::try_from(end.saturating_sub(start)).ok())
    })
}

/// Each test's time, as a run's view and its execution record give it: the
/// longest record of each attempt, summed over its retries, then over the
/// tests of one file and name. Worked out from the results alone, with no
/// analysis, so a run keeps it as it ends (`test-times.json`).
pub(crate) fn test_times<'r, S: 'r, B: 'r, V: 'r>(
    results: impl IntoIterator<Item = &'r TestResultRecord<S, B, V>>,
) -> Vec<crate::source_manifest::TestTime> {
    let mut tests = FastMap::<&str, (&str, Option<&str>, BTreeMap<usize, u64>)>::default();
    for raw in results {
        let (_, _, durations) = tests
            .entry(raw_test_id(raw))
            .or_insert_with(|| (&raw.test, raw.test_file.as_deref(), BTreeMap::new()));
        if let Some(ms) = attempt_ms(raw) {
            let longest = durations.entry(raw.retry.unwrap_or(0)).or_default();
            *longest = (*longest).max(ms);
        }
    }
    // Every test the record of what each test ran will name, as the view
    // names them: by file and name, timed or not.
    let mut times = BTreeMap::<(&str, &str), Option<u64>>::new();
    for (name, file, durations) in tests.into_values() {
        let Some(file) = file else {
            continue;
        };
        let time = times.entry((file, name)).or_default();
        if !durations.is_empty() {
            *time = Some(time.unwrap_or(0) + durations.values().sum::<u64>());
        }
    }
    times
        .into_iter()
        .map(
            |((file, name), duration_ms)| crate::source_manifest::TestTime {
                file: file.to_owned(),
                name: name.to_owned(),
                duration_ms,
            },
        )
        .collect()
}

fn raw_test_id<S, B, V>(raw: &TestResultRecord<S, B, V>) -> &str {
    raw.test_id.as_deref().unwrap_or(&raw.test)
}

/// Borrowed rather than copied: a view only reads its results, and copying
/// every result of a 3,900-test run to build the passing view cost a sixth of
/// the analysis.
pub fn passing_coverage_results(raw_results: &[RawTestResult]) -> Vec<&RawTestResult> {
    let mut attempts: BTreeMap<(String, usize), (BTreeSet<String>, bool)> = BTreeMap::new();
    for raw in raw_results {
        let Some(retry) = raw.retry else {
            continue;
        };
        let entry = attempts
            .entry((raw_test_id(raw).into(), retry))
            .or_default();
        if let Some(status) = &raw.status {
            entry.0.insert(status.clone());
        }
        entry.1 |= raw.expected_status.as_deref() == Some("failed");
    }
    let mut terminal_retries = BTreeMap::<String, usize>::new();
    for (test, retry) in attempts.keys() {
        terminal_retries
            .entry(test.clone())
            .and_modify(|value| *value = (*value).max(*retry))
            .or_insert(*retry);
    }
    let accepted = terminal_retries
        .into_iter()
        .filter_map(|(test, retry)| {
            // The retries are read from the attempts' own keys.
            let (statuses, expected_failure) = &attempts[&(test.clone(), retry)];
            (statuses.contains("passed") && !expected_failure).then_some((test, retry))
        })
        .collect::<BTreeSet<_>>();
    raw_results
        .iter()
        .filter(|raw| {
            raw.retry
                .is_some_and(|retry| accepted.contains(&(raw_test_id(raw).into(), retry)))
        })
        .collect()
}

pub fn failed_coverage_results(raw_results: &[RawTestResult]) -> Vec<&RawTestResult> {
    let mut attempts = BTreeMap::<(String, usize), Vec<&RawTestResult>>::new();
    for raw in raw_results {
        if let Some(retry) = raw.retry {
            attempts
                .entry((raw_test_id(raw).to_owned(), retry))
                .or_default()
                .push(raw);
        }
    }
    let failed = attempts
        .into_iter()
        .filter_map(|(identity, records)| {
            // Runner reporters carry expected-status semantics while hook
            // evidence records often do not. Treat reporter records as the
            // authority for the attempt outcome, then retain every companion
            // evidence record only after the attempt is classified.
            let authoritative = records
                .iter()
                .copied()
                .filter(|raw| raw.expected_status.is_some())
                .collect::<Vec<_>>();
            let authoritative = if authoritative.is_empty() {
                records
            } else {
                authoritative
            };
            authoritative
                .iter()
                .any(
                    |raw| match (raw.status.as_deref(), raw.expected_status.as_deref()) {
                        (Some("failed"), Some("failed")) => false,
                        (Some("passed"), Some("failed")) => true,
                        (Some("failed"), _) => true,
                        _ => false,
                    },
                )
                .then_some(identity)
        })
        .collect::<BTreeSet<_>>();
    raw_results
        .iter()
        .filter(|raw| {
            raw.retry
                .is_some_and(|retry| failed.contains(&(raw_test_id(raw).into(), retry)))
        })
        .collect()
}

pub(crate) fn javascript_coverage_model() -> CoverageModelDeclaration {
    CoverageModelDeclaration {
        language: "javascript".into(),
        variant: "masking-short-circuit".into(),
        name: "coverage-completeness-v2".into(),
        completeness_meaning: "Every obligation in the measured model was observed by at least one existing test; test assertions and product correctness are separate assumptions.".into(),
        measured: [
            "executable source lines",
            "executable statements",
            "function entries",
            "true and false outcomes of if, ternary, while, do/while, and classic for decisions",
            "true and false outcomes of every atomic condition in those decisions",
            "masking MC/DC independence for every atomic condition in those decisions",
            "short-circuit and right-evaluated selections for &&, ||, and ?? value expressions, including JSX",
            "short-circuit and evaluated alternatives for logical assignments and optional chains",
            "provided and default-evaluated parameter and destructuring values",
            "try success and catch entry",
            "zero and entered for-in/for-of loops",
            "entered switch cases, defaults, and implicit no-match alternatives",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        not_measured: [
            "all input values or semantic input partitions",
            "all execution paths or ordering/concurrency interleavings",
            "destructuring defaults in classic for initializers (reported as blockers when discovered)",
            "the internal statements and decisions of runtime-generated eval/Function source",
            "mutation score or assertion fault-detection strength",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    }
}

/// One file's counts, derived by the same function that produced the run's
/// totals.
///
/// Every feature that judges a run -- a threshold gate, a changed-line check,
/// an export, an HTML report -- has to agree with the summary it sits beside.
/// Re-deriving a file's denominator independently is how a gate and a report
/// come to disagree about the same run, so this filters the same results and
/// calls the same core.
/// Each file's own summary, every file of the view at once: what summarising
/// the file's decisions, points, branches and lines alone gives. Picking each
/// file's out of the whole view, file by file, was most of publishing a run
/// with many files.
pub fn coverage_summaries_by_file(
    view: &CoverageView,
) -> Result<BTreeMap<&str, CoverageSummary>, ReportError> {
    #[derive(Default)]
    struct OfFile<'a> {
        decisions: Vec<&'a DecisionResult>,
        points: Vec<&'a PointResult>,
        branches: Vec<&'a BranchResult>,
        lines: Vec<&'a LineResult>,
    }
    let mut files = BTreeMap::<&str, OfFile<'_>>::new();
    for decision in &view.decisions {
        files
            .entry(decision.meta.file.as_str())
            .or_default()
            .decisions
            .push(decision);
    }
    for point in &view.points {
        files
            .entry(point.meta.file.as_str())
            .or_default()
            .points
            .push(point);
    }
    for branch in &view.branches {
        files
            .entry(branch.meta.file.as_str())
            .or_default()
            .branches
            .push(branch);
    }
    for line in &view.lines {
        files
            .entry(line.file.as_str())
            .or_default()
            .lines
            .push(line);
    }
    files
        .into_iter()
        .map(|(file, of)| {
            summary_for_results(of.decisions, of.points, of.branches, of.lines, None)
                .map(|summary| (file, summary))
        })
        .collect()
}

/// The entries whose coverage a kind's row counts: every test of the view,
/// and the setup scopes of a kind that has tests. A kind's row counts both.
/// Leaving a test file's own setup out of this put one line in the `unit` row
/// and in `no test`, and the rows added up to more than the run's total. A
/// setup scope of a kind with no test has no row: a server started there is
/// in the total only, and that is what `no test` is for.
pub(crate) fn entries_in_kind_rows(view: &CoverageView) -> BTreeSet<String> {
    let with_tests = view
        .tests
        .iter()
        .filter(|test| test.role == "test")
        .map(|test| test.provenance.kind.as_str())
        .collect::<BTreeSet<_>>();
    view.tests
        .iter()
        .filter(|test| {
            coverage_is_its_own(&test.attribution)
                && (test.role == "test"
                    || (test.role == "setup" && with_tests.contains(test.provenance.kind.as_str())))
        })
        .map(|test| test.id.clone())
        .collect()
}

/// What the tests of a view cover between them, leaving out what ran while
/// no test was running: start-up, module loading, work between tests.
pub(crate) fn summary_for_tests(view: &CoverageView) -> Result<CoverageSummary, ReportError> {
    let selected = entries_in_kind_rows(view);
    summary_for_results(
        &view.decisions,
        &view.points,
        &view.branches,
        &view.lines,
        Some(&selected),
    )
}

fn summary_for_results<'a>(
    decisions: impl IntoIterator<Item = &'a DecisionResult>,
    points: impl IntoIterator<Item = &'a PointResult>,
    branches: impl IntoIterator<Item = &'a BranchResult>,
    lines: impl IntoIterator<Item = &'a LineResult>,
    test_ids: Option<&BTreeSet<String>>,
) -> Result<CoverageSummary, ReportError> {
    // Hashed once: every obligation asks it about each of its tests.
    let test_ids = test_ids.map(|ids| {
        ids.iter()
            .map(String::as_str)
            .collect::<crate::interned::FastSet<&str>>()
    });
    let includes = |tests: &[Id], covered: bool| {
        test_ids.as_ref().map_or(covered, |selected| {
            tests.iter().any(|test| selected.contains(test.as_str()))
        })
    };
    let input = CoverageCoreInput {
        decisions: decisions
            .into_iter()
            .map(|decision| DecisionCoverage {
                condition_count: decision.meta.conditions.len(),
                vectors: decision
                    .vector_observations
                    .iter()
                    .filter(|observation| includes(&observation.tests, true))
                    .map(|observation| observation.vector.clone())
                    .collect(),
            })
            .collect(),
        points: points
            .into_iter()
            .map(|point| PointCoverage {
                kind: point.meta.kind.clone(),
                covered: includes(&point.tests, point.covered),
            })
            .collect(),
        branches: branches
            .into_iter()
            .map(|branch| BranchCoverage {
                kind: branch.meta.kind.clone(),
                alternatives: branch
                    .alternatives
                    .iter()
                    .map(|alternative| includes(&alternative.tests, alternative.covered))
                    .collect(),
            })
            .collect(),
        // A line every frontend declined carries no coverage question, so it
        // is absent from the total rather than counted as uncovered.
        lines: lines
            .into_iter()
            .filter(|line| line.measured)
            .map(|line| includes(&line.tests, line.covered))
            .collect(),
    };
    Ok(analyze_core(&input)?.summary)
}

/// Recompute every structural coverage metric for an arbitrary set of test,
/// setup, and background evidence identities. MC/DC witnesses are rebuilt
/// from the selected observations; existing aggregate verdicts are never
/// reused.
pub fn coverage_summary_for_tests(
    view: &CoverageView,
    test_ids: &BTreeSet<String>,
) -> Result<CoverageSummary, ReportError> {
    summary_for_results(
        &view.decisions,
        &view.points,
        &view.branches,
        &view.lines,
        Some(test_ids),
    )
}

/// Whether a manifest limitation blocks measurement of the denominator, as
/// opposed to declaring a boundary of it. Absent means blocking.
pub fn blocking_limitation(limitation: &Value) -> bool {
    limitation
        .get("blocking")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// The observation a snapshot or a server record made of `vector` for
/// decision `id`, if one did: `vector_indexes` numbers each decision's
/// observations as `vectors_by_decision` holds them.
/// The observation of `vector` of the decision `id`, by the decision's slot
/// (`decision_indexes`) and the index of each slot's vectors.
fn observation_of<'o>(
    (decision_indexes, vector_indexes): (&FastMap<String, usize>, &[FastMap<McdcVector, usize>]),
    vectors_by_decision: &'o mut [Vec<MutableObservation>],
    id: &str,
    vector: &McdcVector,
) -> Option<&'o mut MutableObservation> {
    let slot = *decision_indexes.get(id)?;
    let index = *vector_indexes[slot].get(vector)?;
    vectors_by_decision[slot].get_mut(index)
}

/// The index of `vector` among a decision's observations, the observation
/// added the first time the vector is seen, keyed by the vector itself.
fn observation_index(
    indexes: &mut FastMap<McdcVector, usize>,
    observations: &mut Vec<MutableObservation>,
    vector: &McdcVector,
) -> usize {
    if let Some(index) = indexes.get(vector) {
        return *index;
    }
    observations.push(MutableObservation {
        vector: vector.clone(),
        tests: Vec::new(),
        phases: Vec::new(),
        explicit_phases: Vec::new(),
    });
    let index = observations.len() - 1;
    indexes.insert(vector.clone(), index);
    index
}

/// A test's decisions, gathered by slot, in the order of their ids: the
/// order a map by id gave them. A slot is one id's (`decision_indexes`).
fn decisions_in_id_order(
    decisions: FastMap<usize, OrderedVectors>,
    slot_ids: &[String],
) -> Vec<TestDecisionResult> {
    let mut decisions = decisions.into_iter().collect::<Vec<_>>();
    decisions.sort_unstable_by(|(left, _), (right, _)| slot_ids[*left].cmp(&slot_ids[*right]));
    decisions
        .into_iter()
        .map(|(slot, vectors)| TestDecisionResult {
            id: slot_ids[slot].clone(),
            vectors: vectors.values,
        })
        .collect()
}

/// Count each decision and vector pair once in its phase. Keep the first
/// position so a full report can emit each decision's vectors in order.
/// The index only needs the count, with no copies of the ids or vectors.
#[derive(Clone, Default)]
struct PhaseVectors<'r>(FastMap<(&'r str, &'r McdcVector), usize>);

impl<'r> PhaseVectors<'r> {
    fn insert(&mut self, id: &'r str, vector: &'r McdcVector) {
        let next = self.0.len();
        self.0.entry((id, vector)).or_insert(next);
    }

    fn into_decisions(self) -> Vec<TestDecisionResult> {
        let mut ordered = self
            .0
            .into_iter()
            .map(|((id, vector), position)| (id, position, vector))
            .collect::<Vec<_>>();
        ordered.sort_unstable_by_key(|&(id, position, _)| (id, position));
        ordered
            .chunk_by(|a, b| a.0 == b.0)
            .map(|group| TestDecisionResult {
                id: group[0].0.to_owned(),
                vectors: group.iter().map(|&(_, _, vector)| vector.clone()).collect(),
            })
            .collect()
    }
}

/// The phase an event belongs to: its own, or the one it falls in by time.
fn correlate_event<'a>(
    event: &'a RuntimeEvent,
    ordered_phases: &'a [&CoveragePhase],
) -> Option<&'a str> {
    event
        .phase_id
        .as_deref()
        .or_else(|| phase_at(ordered_phases, event.timestamp_ms))
}

/// The phase an event with none of its own falls in: the last to start at or
/// before it. Times are whole milliseconds, and one phase often ends in the
/// millisecond the next begins: `page.goto` resolves and the test's `expect`
/// starts. What a page ran while it loaded, stamped with that millisecond,
/// went to the `expect`, and now and then all of it did. Work a phase waited
/// for comes before the phase ends, so in that millisecond it is the ending
/// phase's.
fn phase_at<'a>(ordered_phases: &[&'a CoveragePhase], timestamp_ms: i64) -> Option<&'a str> {
    let started = ordered_phases
        .iter()
        .take_while(|phase| phase.started_at_ms <= timestamp_ms)
        .count();
    let last = ordered_phases[..started].last()?;
    let handed_over = last.started_at_ms == timestamp_ms
        && started >= 2
        && ordered_phases[started - 2].ended_at_ms == Some(timestamp_ms)
        && ordered_phases[started - 2].started_at_ms < timestamp_ms;
    Some(
        if handed_over {
            ordered_phases[started - 2]
        } else {
            last
        }
        .id
        .as_str(),
    )
}

/// One lookup per hit while ingesting evidence. All hit relations share these
/// dense numbers, avoiding repeated string hashing and tree comparisons. Even
/// IDs absent from the manifest are retained; output restores lexical ordering.
#[derive(Default)]
struct HitIds {
    names: Vec<Id>,
    numbers: FastMap<Id, u32>,
}

/// The order of the ids that numbers stand for: numbers sort by it instead of
/// by comparing their text.
struct Order {
    /// Each number's position in id order.
    rank: Vec<u32>,
    /// The number at each position.
    number: Vec<u32>,
}

impl Order {
    fn of(names: &[Id]) -> Self {
        let mut number = (0..names.len() as u32).collect::<Vec<_>>();
        number.sort_unstable_by(|left, right| names[*left as usize].cmp(&names[*right as usize]));
        let mut rank = vec![0; names.len()];
        for (position, number) in number.iter().enumerate() {
            rank[*number as usize] = position as u32;
        }
        Self { rank, number }
    }

    /// Numbers, repeats included, once each in id order.
    fn distinct(&self, mut numbers: Vec<u32>) -> Vec<u32> {
        for number in &mut numbers {
            *number = self.rank[*number as usize];
        }
        ascending(&mut numbers, self.number.len());
        for position in &mut numbers {
            *position = self.number[*position as usize];
        }
        numbers
    }
}

/// Sorts `values`, each below `bound`, and takes out the repeats. What a test
/// or phase gathers is a good part of all there is, most often: marking each
/// in a map of bits and reading that once takes less than sorting them.
fn ascending(values: &mut Vec<u32>, bound: usize) {
    if values.is_sorted_by(|left, right| left < right) {
        return;
    }
    if values.len() < bound / 64 {
        values.sort_unstable();
        values.dedup();
        return;
    }
    let mut marked = vec![0_u64; bound.div_ceil(64)];
    values
        .drain(..)
        .for_each(|value| marked[value as usize / 64] |= 1 << (value % 64));
    marked
        .into_iter()
        .enumerate()
        .for_each(|(index, mut word)| {
            while word != 0 {
                values.push(index as u32 * 64 + word.trailing_zeros());
                word &= word - 1;
            }
        });
}

impl HitIds {
    fn number(&mut self, name: &str, ids: &mut Interner) -> u32 {
        if let Some(number) = self.numbers.get(name) {
            return *number;
        }
        let number = self.names.len() as u32;
        let id = ids.id(name);
        self.names.push(id.clone());
        self.numbers.insert(id, number);
        number
    }

    fn names_of(&self, numbers: &[u32]) -> Vec<Id> {
        numbers
            .iter()
            .map(|number| self.names[*number as usize].clone())
            .collect()
    }
}

/// Which tests or phases reached each obligation. Both sides are numbered
/// while ingesting evidence, then restored to sorted ID sets for the report.
#[derive(Default)]
struct References {
    names: Vec<Id>,
    numbers: FastMap<Id, u32>,
    last: Option<u32>,
    by_obligation: Vec<Vec<u32>>,
}

impl References {
    /// The number standing for a test or phase id. The same id usually
    /// arrives many times in a row, so the last one is checked first.
    fn number(&mut self, name: &str, ids: &mut Interner) -> u32 {
        if let Some(number) = self.last
            && self.names[number as usize] == name
        {
            return number;
        }
        let number = match self.numbers.get(name) {
            Some(number) => *number,
            None => {
                let number = self.names.len() as u32;
                let id = ids.id(name);
                self.names.push(id.clone());
                self.numbers.insert(id, number);
                number
            }
        };
        self.last = Some(number);
        number
    }

    fn add_number(&mut self, obligation: u32, number: u32) {
        let obligation = obligation as usize;
        if self.by_obligation.len() <= obligation {
            self.by_obligation.resize_with(obligation + 1, Vec::new);
        }
        let reached = &mut self.by_obligation[obligation];
        if reached.last() != Some(&number) {
            reached.push(number);
        }
    }

    fn into_relation(self, include_names: bool) -> Relation {
        let mut relation = Relation {
            order: Order::of(&self.names),
            names: self.names,
            by_hit: Vec::new(),
            none: Reached::default(),
        };
        relation.by_hit = self
            .by_obligation
            .into_iter()
            .map(|reached| relation.reached_with(reached, include_names))
            .collect();
        relation
    }
}

/// A `References` restored for the report: what reached each obligation,
/// and the table its numbers index.
struct Relation {
    names: Vec<Id>,
    order: Order,
    /// By hit number: an obligation is looked up once by its id, not once
    /// per relation.
    by_hit: Vec<Reached>,
    none: Reached,
}

impl Relation {
    /// What reached the obligation of hit number `hit`: nothing, for one no
    /// test reached.
    fn of(&self, hit: Option<u32>) -> &Reached {
        hit.and_then(|hit| self.by_hit.get(hit as usize))
            .unwrap_or(&self.none)
    }

    /// Numbers of this relation as the ids they stand for, in id order and
    /// once each: the set the report writes.
    fn reached(&self, numbers: Vec<u32>) -> Reached {
        self.reached_with(numbers, true)
    }

    // Confidence and line aggregation read numbers. Only expand them into
    // names where the report or index actually stores the identifiers.
    fn reached_with(&self, numbers: Vec<u32>, include_names: bool) -> Reached {
        let numbers = self.order.distinct(numbers);
        Reached {
            names: if include_names {
                numbers
                    .iter()
                    .map(|number| self.names[*number as usize].clone())
                    .collect()
            } else {
                IdList::default()
            },
            numbers,
        }
    }
}

/// Which tests or phases reached one obligation: their ids in id order, and
/// beside each the number its relation gave it.
#[derive(Default)]
struct Reached {
    names: IdList,
    numbers: Vec<u32>,
}

/// What confidence reads of one test.
#[derive(PartialEq)]
struct TestTraits<'t> {
    setup: bool,
    background: bool,
    runner: &'t str,
    kind: &'t str,
}

impl<'t> TestTraits<'t> {
    fn of(role: &str, runner: &'t str, kind: &'t str) -> Self {
        Self {
            setup: role == "setup",
            background: role == "background",
            runner,
            kind,
        }
    }
}

/// What confidence reads of the tests a relation numbers. A run has a few
/// kinds of test, and mentions its tests millions of times.
struct TestGroups<'t> {
    groups: Vec<TestTraits<'t>>,
    /// By test number, the group the test is of.
    of: Vec<u32>,
}

impl<'t> TestGroups<'t> {
    fn new(tests: impl Iterator<Item = TestTraits<'t>>) -> Self {
        let mut groups = Vec::new();
        let of = tests
            .map(|traits| {
                let known = groups.iter().position(|group| *group == traits);
                known.unwrap_or_else(|| {
                    groups.push(traits);
                    groups.len() - 1
                }) as u32
            })
            .collect();
        Self { groups, of }
    }

    /// The groups the tests of `numbers` are of.
    fn among(&self, numbers: &[u32]) -> impl Iterator<Item = &TestTraits<'t>> {
        let mut among = vec![false; self.groups.len()];
        for number in numbers {
            among[self.of[*number as usize] as usize] = true;
        }
        let groups = self.groups.iter().zip(among);
        groups.filter_map(|(group, among)| among.then_some(group))
    }
}

/// What confidence reads of one phase.
#[derive(Clone, Copy, PartialEq)]
enum PhaseTrait {
    Action,
    Setup,
    Background,
    Other,
}

impl PhaseTrait {
    fn of(kind: &str) -> Self {
        match kind {
            "action" => Self::Action,
            "setup" => Self::Setup,
            "background" => Self::Background,
            _ => Self::Other,
        }
    }
}

/// How a point, alternative, line or vector was reached, from the tests
/// and phases that reached it: read from per-number tables, since a run
/// mentions its tests millions of times and a lookup per mention hashed an
/// id each time.
fn confidence_from(
    tests: &Reached,
    phases: &Reached,
    has_action: bool,
    test_groups: &TestGroups<'_>,
    phase_traits: &[PhaseTrait],
) -> CoverageConfidence {
    let has_test = !tests.numbers.is_empty();
    let mut setup_roles = true;
    let mut background_roles = true;
    let mut runners = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    for test in test_groups.among(&tests.numbers) {
        setup_roles &= test.setup;
        background_roles &= test.background;
        runners.insert(test.runner);
        kinds.insert(test.kind);
    }
    let has_phase = !phases.numbers.is_empty();
    let mut setup_phases = true;
    let mut background_phases = true;
    for number in &phases.numbers {
        let phase = phase_traits[*number as usize];
        setup_phases &= phase == PhaseTrait::Setup;
        background_phases &= phase == PhaseTrait::Background;
    }
    let level = if tests.names.is_empty() {
        "unexecuted"
    } else if has_action {
        "action"
    } else {
        "executed"
    };
    CoverageConfidence {
        level: level.into(),
        setup_only: if has_phase {
            setup_phases
        } else {
            has_test && setup_roles
        },
        background_only: if has_phase {
            background_phases
        } else {
            has_test && background_roles
        },
        tests: tests.names.clone(),
        runners: runners.into_iter().map(str::to_owned).collect(),
        e2e: kinds.contains("e2e"),
        kinds: kinds.into_iter().map(str::to_owned).collect(),
    }
}

pub fn create_coverage_view(
    manifest: &CoverageManifest,
    raw_results: &[RawTestResult],
    generated_at: &str,
) -> Result<CoverageView, ReportError> {
    create_coverage_view_with_model(
        manifest,
        &raw_results.iter().collect::<Vec<_>>(),
        generated_at,
        &javascript_coverage_model(),
        &mut Interner::default(),
    )
}

/// A file a frontend could not measure at all carries one limitation that
/// says so (`"wholeFile": true`): a Rust Worker no test's `wrangler dev`
/// ran. Its obligations leave the covered/uncovered denominator, as declined
/// ones do, its scope entry is left out with the limitation's reason, and
/// the note blocks the run's measurement, so the file reads as not measured
/// rather than as code the tests missed. The
/// manifest keeps the note alone: runs that measured the file and runs that
/// could not have one denominator, and merge.
fn whole_files_unmeasured(manifest: &CoverageManifest) -> Option<CoverageManifest> {
    let reasons = manifest
        .limitations
        .iter()
        .filter(|limitation| limitation.get("wholeFile").and_then(Value::as_bool) == Some(true))
        .filter_map(|limitation| {
            Some((
                limitation.get("file")?.as_str()?.to_owned(),
                limitation.get("reason")?.as_str()?.to_owned(),
            ))
        })
        .collect::<BTreeMap<_, _>>();
    if reasons.is_empty() {
        return None;
    }
    let mut manifest = manifest.clone();
    let mut unmeasured = manifest.unmeasured.iter().cloned().collect::<BTreeSet<_>>();
    unmeasured.extend(
        manifest
            .points
            .iter()
            .filter(|point| reasons.contains_key(&point.file))
            .map(|point| point.id.clone())
            .chain(
                manifest
                    .decisions
                    .iter()
                    .filter(|decision| reasons.contains_key(&decision.file))
                    // With the outcome branch the report makes for a decision
                    // declared without one.
                    .flat_map(|decision| {
                        let outcome = format!("{}:outcome", decision.id);
                        [
                            decision.id.clone(),
                            format!("{outcome}:true"),
                            format!("{outcome}:false"),
                            outcome,
                        ]
                    }),
            )
            .chain(
                manifest
                    .branches
                    .iter()
                    .filter(|branch| reasons.contains_key(&branch.file))
                    .flat_map(|branch| {
                        std::iter::once(branch.id.clone()).chain(
                            branch
                                .alternatives
                                .iter()
                                .map(|alternative| alternative.id.clone()),
                        )
                    }),
            ),
    );
    manifest.unmeasured = unmeasured.into_iter().collect();
    // The file's own limitations say nothing once none of it is counted;
    // its note stays, as a limitation that blocks: the file could have been
    // measured and was not, so the run's measurement is not complete.
    manifest.limitations.retain_mut(|limitation| {
        let whole = limitation.get("wholeFile").and_then(Value::as_bool) == Some(true);
        if whole {
            limitation["blocking"] = Value::Bool(true);
        }
        whole
            || limitation
                .get("file")
                .and_then(Value::as_str)
                .is_none_or(|file| !reasons.contains_key(file))
    });
    if let Some(entries) = manifest
        .scope
        .as_mut()
        .and_then(|scope| scope.get_mut("entries"))
        .and_then(Value::as_array_mut)
    {
        let mut unlisted = reasons.clone();
        for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
            let reason = entry
                .get("file")
                .and_then(Value::as_str)
                .and_then(|file| unlisted.remove(file));
            if let Some(reason) = reason {
                entry.insert("status".into(), "excluded".into());
                entry.insert("reason".into(), reason.into());
            }
        }
        entries.extend(unlisted.into_iter().map(
            |(file, reason)| serde_json::json!({"file": file, "status": "excluded", "reason": reason}),
        ));
    }
    Some(manifest)
}

fn create_coverage_view_with_model(
    manifest: &CoverageManifest,
    raw_results: &[&RawTestResult],
    generated_at: &str,
    coverage_model: &CoverageModelDeclaration,
    ids: &mut Interner,
) -> Result<CoverageView, ReportError> {
    build_view(
        manifest,
        raw_results,
        generated_at,
        coverage_model,
        ids,
        None,
    )
}

/// For the index, borrow the phase declarations and retain only the
/// counts it stores. All test, point, line and decision relations are
/// computed by the same pass, including explicit and inferred events.
fn build_view<'r>(
    manifest: &CoverageManifest,
    raw_results: &[&'r RawTestResult],
    generated_at: &str,
    coverage_model: &CoverageModelDeclaration,
    ids: &mut Interner,
    mut rows: Option<&mut Vec<PhaseRow<'r>>>,
) -> Result<CoverageView, ReportError> {
    let settled;
    let manifest = match whole_files_unmeasured(manifest) {
        Some(applied) => {
            settled = applied;
            &settled
        }
        None => manifest,
    };
    let mut decision_metadata = manifest.decisions.clone();
    let decision_indexes = decision_metadata
        .iter()
        .enumerate()
        .map(|(index, meta)| (meta.id.clone(), index))
        .collect::<FastMap<_, _>>();
    // Each measured decision's observations, the index of each of its
    // vectors among them, and the numbers of `tests_by_hit`'s tests that
    // observed it, as they arrive, in the decision's slot
    // (`decision_indexes`): looked up by its id once for each vector, where
    // three maps by id were each looked up again.
    let slots = decision_metadata.len();
    // Each slot's decision id, for a test's decisions in id order: taken
    // here, in the manifest's order, before the metadata is sorted.
    let slot_ids = decision_metadata
        .iter()
        .map(|meta| meta.id.clone())
        .collect::<Vec<_>>();
    let mut vectors_by_decision = vec![Vec::<MutableObservation>::new(); slots];
    let mut vector_indexes = vec![FastMap::<McdcVector, usize>::default(); slots];
    let mut tests_by_decision = vec![Vec::<u32>::new(); slots];
    let mut tests_by_hit = References::default();
    let mut hit_ids = HitIds::default();
    let mut tests_by_id = FastMap::<Id, MutableTest>::default();
    let mut test_order = Vec::<Id>::new();
    let phase_count = raw_results.iter().map(|raw| raw.phases.len()).sum();
    let mut phases_by_id = FastMap::<&str, usize>::default();
    let mut phases = Vec::with_capacity(phase_count);
    let mut phases_by_hit = References::default();
    // A hit's explicit phases use the same numbers as all its phases.
    // Confidence only asks whether one of them is an action. Resolve that
    // after ingesting every declaration, including repeated phase ids.
    let mut explicit_hits = Vec::<Vec<u32>>::new();
    let mut tag_hit = |hit: u32, number: u32| {
        let hit = hit as usize;
        if explicit_hits.len() <= hit {
            explicit_hits.resize_with(hit + 1, Vec::new);
        }
        let tagged = &mut explicit_hits[hit];
        if tagged.last() != Some(&number) {
            tagged.push(number);
        }
    };

    for raw in raw_results {
        let id = ids.id(raw_test_id(raw));
        if !tests_by_id.contains_key(&id) {
            test_order.push(id.clone());
            tests_by_id.insert(
                id.clone(),
                MutableTest {
                    id: id.to_string(),
                    name: raw.test.clone(),
                    file: raw.test_file.clone(),
                    title: raw.title.clone(),
                    retries: raw.retry.into_iter().collect(),
                    attempts: Attempts::default(),
                    durations: BTreeMap::new(),
                    provenance: raw.provenance.clone(),
                    role: raw.role.clone(),
                    attribution: raw.attribution.clone(),
                    hits: Vec::new(),
                    decisions: FastMap::default(),
                },
            );
        }
        let test = tests_by_id.get_mut(&id).expect("test was inserted");
        // A test's records can disagree about how exactly its coverage is its
        // own, and the least exact one is true of the whole: Playwright's
        // outcome record says nothing about coverage and often arrives first,
        // before the record that says a worker could not be read.
        test.attribution = least_exact(&test.attribution, &raw.attribution);
        if let Some(retry) = raw.retry {
            test.retries.insert(retry);
        }
        test.attempts.record(&raw.told());
        if let Some(ms) = attempt_ms(raw) {
            let longest = test.durations.entry(raw.retry.unwrap_or(0)).or_default();
            *longest = (*longest).max(ms);
        }

        let mut ordered_phases = raw.phases.iter().collect::<Vec<_>>();
        ordered_phases.sort_by_key(|phase| phase.started_at_ms);
        for phase in &ordered_phases {
            let slot = *phases_by_id.entry(&phase.id).or_insert(phases.len());
            let state = MutablePhase {
                phase,
                test: id.clone(),
                hits: Vec::new(),
                decisions: PhaseVectors::default(),
                browser_events: 0,
                server_events: 0,
                explicit_events: 0,
                inferred_events: 0,
                explicit_browser_events: 0,
                inferred_browser_events: 0,
                explicit_server_events: 0,
                inferred_server_events: 0,
            };
            if slot == phases.len() {
                phases.push(state);
            } else {
                phases[slot] = state;
            }
        }

        let test_number = tests_by_hit.number(&id, ids);
        let snapshots = raw
            .runtime
            .iter()
            .map(|snapshot| (snapshot, false))
            .chain(raw.browser.iter().map(|snapshot| (snapshot, true)));
        for (snapshot, browser) in snapshots {
            for decision in &snapshot.decisions {
                // Code the manifest does not measure, as a hit of it is.
                let Some(&slot) = decision_indexes.get(decision.id.as_str()) else {
                    continue;
                };
                for vector in &decision.vectors {
                    let observation_index = observation_index(
                        &mut vector_indexes[slot],
                        &mut vectors_by_decision[slot],
                        vector,
                    );
                    let observations = &mut vectors_by_decision[slot];
                    observations[observation_index].tests.push(test_number);
                    test.decisions.entry(slot).or_default().insert(vector);
                }
                if !decision.vectors.is_empty() {
                    tests_by_decision[slot].push(test_number);
                }
            }
            let test_hits = &mut test.hits;
            for hit in snapshot.hits.iter() {
                let hit = hit_ids.number(hit, ids);
                tests_by_hit.add_number(hit, test_number);
                test_hits.push(hit);
            }
            // Vitest's runtime snapshot comes from the test's own realm. Its
            // probes know the active assertion, including when there is none.
            // Several later assertions can start in the millisecond of a hit.
            let fallback_phases = if !browser && raw.provenance.runner == "vitest" {
                &[][..]
            } else {
                ordered_phases.as_slice()
            };
            // An assertion can witness thousands of consecutive events.
            // No phase declaration changes while reading one snapshot.
            let mut last_phase = None;
            for event in &snapshot.events {
                let explicit = event.phase_id.is_some();
                let Some(phase_id) = correlate_event(event, fallback_phases) else {
                    continue;
                };
                let (slot, number) = match last_phase {
                    Some((previous, destination)) if previous == phase_id => destination,
                    _ => {
                        let Some(&slot) = phases_by_id.get(phase_id) else {
                            continue;
                        };
                        let destination = (slot, phases_by_hit.number(phase_id, ids));
                        last_phase = Some((phase_id, destination));
                        destination
                    }
                };
                let phase = &mut phases[slot];
                if event.environment == "browser" {
                    phase.browser_events += 1;
                    if explicit {
                        phase.explicit_browser_events += 1;
                    } else {
                        phase.inferred_browser_events += 1;
                    }
                } else {
                    phase.server_events += 1;
                    if explicit {
                        phase.explicit_server_events += 1;
                    } else {
                        phase.inferred_server_events += 1;
                    }
                }
                if explicit {
                    phase.explicit_events += 1;
                } else {
                    phase.inferred_events += 1;
                }
                if event.event_type == "hit" {
                    let hit = hit_ids.number(&event.id, ids);
                    phase.hits.push(hit);
                    phases_by_hit.add_number(hit, number);
                    if explicit {
                        tag_hit(hit, number);
                    }
                } else if event.event_type == "decision" {
                    let vector = event
                        .vector
                        .as_ref()
                        .ok_or_else(|| ReportError::InvalidEvent(event.id.clone()))?;
                    phase.decisions.insert(&event.id, vector);
                    let observation = observation_of(
                        (&decision_indexes, vector_indexes.as_slice()),
                        &mut vectors_by_decision,
                        &event.id,
                        vector,
                    );
                    if let Some(observation) = observation {
                        observation.phases.push(number);
                        if explicit {
                            observation.explicit_phases.push(number);
                        }
                    }
                } else {
                    return Err(ReportError::InvalidEvent(event.event_type.clone()));
                }
            }
            // A snapshot that names its phase: each hit and each decision
            // vector is an explicit event of it, counted and related exactly
            // as the event the frontend no longer writes would have been.
            if let Some(phase_id) = snapshot.phase_id.as_deref()
                && let Some(phase) = phases_by_id.get(phase_id).map(|&slot| &mut phases[slot])
            {
                let observed = snapshot.hits.len()
                    + snapshot
                        .decisions
                        .iter()
                        .map(|decision| decision.vectors.len())
                        .sum::<usize>();
                if browser {
                    phase.browser_events += observed;
                    phase.explicit_browser_events += observed;
                } else {
                    phase.server_events += observed;
                    phase.explicit_server_events += observed;
                }
                phase.explicit_events += observed;
                let number = phases_by_hit.number(phase_id, ids);
                for hit in snapshot.hits.iter() {
                    let hit = hit_ids.number(hit, ids);
                    phase.hits.push(hit);
                    phases_by_hit.add_number(hit, number);
                    tag_hit(hit, number);
                }
                for decision in &snapshot.decisions {
                    let id = &decision.id;
                    for vector in &decision.vectors {
                        phase.decisions.insert(id, vector);
                        let observation = observation_of(
                            (&decision_indexes, vector_indexes.as_slice()),
                            &mut vectors_by_decision,
                            id,
                            vector,
                        );
                        if let Some(observation) = observation {
                            observation.phases.push(number);
                            observation.explicit_phases.push(number);
                        }
                    }
                }
            }
        }

        // A shared probe describes one hit or one vector. Its entry in this
        // result's test relation stays the same through all its assertions.
        // Every occurrence still visits its own phase and time below. The
        // records hold every probe alive until this lookup is discarded.
        #[derive(Clone, Copy)]
        enum Registration<'r> {
            Hit(u32),
            Decision(&'r str, &'r McdcVector, usize, usize),
        }
        let mut by_probe = FastMap::default();
        let mut last_context = None;
        let mut destination = None;
        for record in &raw.server {
            // A writer's note that it records values covers nothing.
            if record.record_type == SERVER_VALUES_RECORD {
                continue;
            }
            let key = std::sync::Arc::as_ptr(&record.probe);
            let registered = if let Some(&known) = by_probe.get(&key) {
                known
            } else {
                let fresh =
                    if record.record_type == "decision" {
                        let decision = record.id.as_deref().ok_or_else(|| {
                            ReportError::InvalidServerRecord("missing decision id".into())
                        })?;
                        let vector = record.vector.as_ref().ok_or_else(|| {
                            ReportError::InvalidServerRecord("missing vector".into())
                        })?;
                        let Some(&slot) = decision_indexes.get(decision) else {
                            continue;
                        };
                        let index = observation_index(
                            &mut vector_indexes[slot],
                            &mut vectors_by_decision[slot],
                            vector,
                        );
                        let observations = &mut vectors_by_decision[slot];
                        observations[index].tests.push(test_number);
                        test.decisions.entry(slot).or_default().insert(vector);
                        tests_by_decision[slot].push(test_number);
                        Registration::Decision(decision, vector, slot, index)
                    } else if record.record_type == "hit" {
                        let hit = record.id.as_ref().ok_or_else(|| {
                            ReportError::InvalidServerRecord("missing hit id".into())
                        })?;
                        let number = hit_ids.number(hit, ids);
                        tests_by_hit.add_number(number, test_number);
                        test.hits.push(number);
                        Registration::Hit(number)
                    } else {
                        return Err(ReportError::InvalidServerRecord(record.record_type.clone()));
                    };
                if raw.server.len() >= SERVER_BLOCK_SIZE {
                    by_probe.insert(key, fresh);
                }
                fresh
            };
            // One row shares the exact scope, request, timestamp and phase.
            // Keep each occurrence, looking up that destination once per row.
            let context = std::sync::Arc::as_ptr(&record.context);
            if last_context != Some(context) {
                last_context = Some(context);
                destination = (|| {
                    let timestamp_ms = record.context.timestamp_ms?;
                    // node:test writes its own probes as server records. An absent
                    // phase there means no assertion was active, even if the next
                    // one starts in this millisecond. Keep time correlation for
                    // background requests that carried no test context.
                    let fallback =
                        if raw.provenance.runner == "node:test" && record.context.scope.is_some() {
                            &[][..]
                        } else {
                            ordered_phases.as_slice()
                        };
                    let explicit = record.context.phase_id.is_some();
                    let phase_id = record
                        .context
                        .phase_id
                        .as_deref()
                        .or_else(|| phase_at(fallback, timestamp_ms))?;
                    let slot = *phases_by_id.get(phase_id)?;
                    let number = phases_by_hit.number(phase_id, ids);
                    let tagged = explicit.then_some(number);
                    Some((slot, number, tagged))
                })();
            }
            let Some((phase_slot, number, tagged)) = destination else {
                continue;
            };
            let phase = &mut phases[phase_slot];
            phase.server_events += 1;
            if tagged.is_some() {
                phase.explicit_events += 1;
                phase.explicit_server_events += 1;
            } else {
                phase.inferred_events += 1;
                phase.inferred_server_events += 1;
            }
            let (record_id, vector, slot, index) = match registered {
                Registration::Hit(hit) => {
                    phase.hits.push(hit);
                    phases_by_hit.add_number(hit, number);
                    if let Some(tag) = tagged {
                        tag_hit(hit, tag);
                    }
                    continue;
                }
                Registration::Decision(id, vector, slot, index) => (id, vector, slot, index),
            };
            phase.decisions.insert(record_id, vector);
            let observation = &mut vectors_by_decision[slot][index];
            observation.phases.push(number);
            if let Some(tag) = tagged {
                observation.explicit_phases.push(tag);
            }
        }
    }

    decision_metadata.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then(left.line.cmp(&right.line))
            .then(left.column.cmp(&right.column))
    });
    // A published index stores phase identifiers on lines and vectors.
    // Points and alternatives still need every phase number for confidence.
    let details = rows.is_none();
    let (tests_by_hit, phases_by_hit) = std::thread::scope(|scope| {
        let tests = crate::threads::spawn_scoped(scope, || tests_by_hit.into_relation(true));
        let phases = phases_by_hit.into_relation(details);
        (tests.join().unwrap_or_else(crate::threads::rethrow), phases)
    });
    // A frontend can decline a decision after observing some vectors.
    // Keep the raw observations for deriving any measured branch outcomes,
    // but no test or phase should refer to a decision the view leaves out.
    let omitted = manifest
        .unmeasured
        .iter()
        .map(String::as_str)
        .filter(|id| decision_indexes.contains_key(*id))
        .collect::<HashSet<_>>();
    if !omitted.is_empty() {
        for test in tests_by_id.values_mut() {
            test.decisions
                .retain(|slot, _| !omitted.contains(slot_ids[*slot].as_str()));
        }
        for phase in &mut phases {
            phase.decisions.0.retain(|(id, _), _| !omitted.contains(id));
        }
    }
    // A frontend may decline one outcome of a branch (a block that can never
    // be entered, a rescue that can never be reached) or the whole branch;
    // a branch whose every outcome is declined is declined itself.
    let mut declined = manifest.unmeasured.iter().collect::<BTreeSet<_>>();
    for branch in &manifest.branches {
        if !branch.alternatives.is_empty()
            && branch
                .alternatives
                .iter()
                .all(|alternative| declined.contains(&alternative.id))
        {
            declined.insert(&branch.id);
        }
    }
    // What confidence asks of each test and phase a relation numbers, looked
    // up once per number rather than once per mention: a run's points and
    // lines mention tests millions of times, and each lookup hashed an id.
    // A relation numbers only the tests and phases registered above.
    // Owned, so the stages below can each take what they consume -- the
    // tests, the phases -- while all of them read these.
    let test_roles = tests_by_hit
        .names
        .iter()
        .map(|name| {
            let test = &tests_by_id[name];
            (
                test.role.clone(),
                test.provenance.runner.clone(),
                test.provenance.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let test_groups = TestGroups::new(
        test_roles
            .iter()
            .map(|(role, runner, kind)| TestTraits::of(role, runner, kind)),
    );
    let phase_traits = phases_by_hit
        .names
        .iter()
        .map(|name| PhaseTrait::of(&phases[phases_by_id[name.as_str()]].phase.kind))
        .collect::<Vec<_>>();
    drop(phases_by_id);
    let has_action = |numbers: &[u32]| {
        numbers
            .iter()
            .any(|number| phase_traits[*number as usize] == PhaseTrait::Action)
    };
    let actions = explicit_hits
        .into_iter()
        .map(|numbers| has_action(&numbers))
        .collect::<Vec<_>>();
    let action_at = |hit: Option<u32>| {
        hit.and_then(|number| actions.get(number as usize))
            .copied()
            .unwrap_or(false)
    };
    let confidence = |tests: &Reached, phases: &Reached, action| {
        confidence_from(tests, phases, action, &test_groups, &phase_traits)
    };
    // A decision's two outcomes are branch outcomes. Python, Ruby and Rust
    // declare them as a branch of their own, `<decision>:outcome`; for a
    // decision declared without one, the branch is made here from the
    // decision's vectors, so every language counts and lists outcomes the
    // same way and no decision is counted twice.
    let declared_branches = manifest
        .branches
        .iter()
        .map(|branch| branch.id.as_str())
        .collect::<HashSet<_>>();
    // Each point's hit number, and where it sits as its place among the
    // lines that have one, in the order the `SourceLine`s they stand for sort
    // in: a line, test or phase gathers points by these numbers, and each
    // point's id and file are looked up once.
    let mut point_files = manifest
        .points
        .iter()
        .map(|point| point.file.as_str())
        .collect::<Vec<_>>();
    point_files.sort_unstable();
    point_files.dedup();
    let mut file_rank = 0;
    let point_locations = manifest
        .points
        .iter()
        .map(|point| {
            // A file's points arrive together.
            if point_files[file_rank] != point.file {
                file_rank = point_files
                    .binary_search(&point.file.as_str())
                    .expect("every point file is listed");
            }
            (file_rank as u32, point.line)
        })
        .collect::<Vec<_>>();
    let mut places = point_locations.clone();
    places.sort_unstable();
    places.dedup();
    let mut place = 0;
    let point_places = point_locations
        .into_iter()
        .map(|location| {
            // A line's points arrive together, and lines in order.
            if places[place] != location {
                place += 1;
            }
            if places.get(place) != Some(&location) {
                place = places
                    .binary_search(&location)
                    .expect("every line is listed");
            }
            place as u32
        })
        .collect::<Vec<_>>();
    let point_files = point_files
        .into_iter()
        .map(|file| ids.id(file))
        .collect::<Vec<_>>();
    let point_hits = manifest
        .points
        .iter()
        .map(|point| hit_ids.numbers.get(point.id.as_str()).copied())
        .collect::<Vec<_>>();
    let source_line = |place: u32| {
        let (file, line) = places[place as usize];
        SourceLine {
            file: point_files[file as usize].clone(),
            line,
        }
    };

    // Where each hit sits, by hit number.
    let hit_order = Order::of(&hit_ids.names);
    let mut hit_places = vec![None; hit_ids.names.len()];
    for (hit, place) in point_hits.iter().zip(&point_places) {
        if let Some(number) = hit {
            hit_places[*number as usize] = Some(*place);
        }
    }
    let places = &places;
    let lines_of = |hits: &[u32]| {
        let mut located = hits
            .iter()
            .filter_map(|hit| hit_places[*hit as usize])
            .collect::<Vec<_>>();
        ascending(&mut located, places.len());
        located
    };
    // What each obligation, line, test and phase records is worked out in
    // stages that read what was gathered above and nothing another stage
    // writes, so they run side by side: one after another they were most of
    // a large run's analysis, on one core.
    let (tests_by_hit, phases_by_hit) = (&tests_by_hit, &phases_by_hit);
    let (declined, declared_branches, hit_ids) = (&declined, &declared_branches, &hit_ids);
    let hit_order = &hit_order;
    let decision_indexes = &decision_indexes;
    let decide = move || -> Result<(Vec<DecisionResult>, Vec<BranchResult>), ReportError> {
        let (mut vectors_by_decision, mut tests_by_decision) =
            (vectors_by_decision, tests_by_decision);
        let mut outcome_branches = Vec::new();
        let mut decisions = Vec::with_capacity(decision_metadata.len());
        for meta in decision_metadata {
            // The first of the metadata with the id takes its slot, as
            // taking it from a map by id did.
            let slot = decision_indexes.get(meta.id.as_str()).copied();
            let mutable = slot
                .map(|slot| std::mem::take(&mut vectors_by_decision[slot]))
                .unwrap_or_default();
            let outcome_id = format!("{}:outcome", meta.id);
            if !declared_branches.contains(outcome_id.as_str()) {
                let alternatives = [true, false]
                    .into_iter()
                    .map(|outcome| {
                        let (mut tests, mut phases) = (Vec::new(), Vec::new());
                        let mut action = false;
                        for observation in mutable
                            .iter()
                            .filter(|observation| observation.vector.outcome == outcome)
                        {
                            tests.extend(&observation.tests);
                            phases.extend(&observation.phases);
                            action |= has_action(&observation.explicit_phases);
                        }
                        let tests = tests_by_hit.reached(tests);
                        let phases = phases_by_hit.reached_with(phases, details);
                        AlternativeResult {
                            id: format!("{outcome_id}:{outcome}"),
                            label: outcome.to_string(),
                            covered: !tests.names.is_empty(),
                            confidence: confidence(&tests, &phases, action),
                            tests: tests.names,
                            phases: phases.names,
                        }
                    })
                    .collect::<Vec<_>>();
                outcome_branches.push(BranchResult {
                    covered: alternatives.iter().all(|alternative| alternative.covered),
                    meta: BranchMeta {
                        id: outcome_id,
                        kind: meta.kind.clone(),
                        file: meta.file.clone(),
                        line: meta.line,
                        column: meta.column,
                        source: meta.source.clone(),
                        alternatives: alternatives
                            .iter()
                            .map(|alternative| BranchAlternativeMeta {
                                id: alternative.id.clone(),
                                label: alternative.label.clone(),
                            })
                            .collect(),
                    },
                    alternatives,
                });
            }
            let mut observations = Vec::with_capacity(mutable.len());
            let mut observed_phases = Vec::new();
            let mut observed_action = false;
            for observation in mutable {
                let tests = tests_by_hit.reached(observation.tests);
                let phases = phases_by_hit.reached(observation.phases);
                let explicit = phases_by_hit.reached(observation.explicit_phases);
                observed_phases.extend(&phases.numbers);
                let action = has_action(&explicit.numbers);
                observed_action |= action;
                observations.push(VectorObservation {
                    vector: observation.vector,
                    confidence: confidence(&tests, &phases, action),
                    tests: tests.names,
                    phases: phases.names,
                    explicit_phases: explicit.names,
                });
            }
            let vectors = observations
                .iter()
                .map(|observation| observation.vector.clone())
                .collect::<Vec<_>>();
            let witnesses = find_witnesses_for_conditions(&vectors, meta.conditions.len())
                .map_err(|error| ReportError::DecisionAnalysis {
                    decision_id: meta.id.clone(),
                    error,
                })?;
            let conditions = meta
                .conditions
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    let witness = witnesses[index].map(|witness| {
                        [
                            vectors[witness.first].clone(),
                            vectors[witness.second].clone(),
                        ]
                    });
                    let witness_tests = witnesses[index].map(|witness| {
                        [
                            observations[witness.first].tests.clone(),
                            observations[witness.second].tests.clone(),
                        ]
                    });
                    ConditionResult {
                        index,
                        source: source.clone(),
                        covered: witness.is_some(),
                        witness,
                        witness_tests,
                    }
                })
                .collect::<Vec<_>>();
            let decision_tests = slot
                .map(|slot| std::mem::take(&mut tests_by_decision[slot]))
                .unwrap_or_default();
            let decision_tests = tests_by_hit.reached(decision_tests);
            let decision_confidence = confidence(
                &decision_tests,
                &phases_by_hit.reached_with(observed_phases, false),
                observed_action,
            );
            decisions.push(DecisionResult {
                executed: !vectors.is_empty(),
                covered: conditions.iter().all(|condition| condition.covered),
                meta,
                vectors,
                vector_observations: observations,
                conditions,
                tests: decision_tests.names,
                confidence: decision_confidence,
            });
        }

        Ok((decisions, outcome_branches))
    };
    let measure = || {
        let points = manifest
            .points
            .iter()
            .cloned()
            .zip(&point_hits)
            .map(|(meta, hit)| {
                let hit = *hit;
                let tests = tests_by_hit.of(hit);
                let phases = phases_by_hit.of(hit);
                let action = action_at(hit);
                PointResult {
                    measured: !declined.contains(&meta.id),
                    covered: !tests.numbers.is_empty(),
                    confidence: confidence(tests, phases, action),
                    meta,
                    tests: tests.names.clone(),
                    phases: phases.names.clone(),
                }
            })
            .collect::<Vec<_>>();

        let branches = manifest
            .branches
            .iter()
            .cloned()
            .map(|mut meta| {
                // A declined outcome leaves the denominator; the others stay.
                meta.alternatives
                    .retain(|alternative| !declined.contains(&alternative.id));
                let alternatives = meta
                    .alternatives
                    .iter()
                    .map(|alternative| {
                        let hit = hit_ids.numbers.get(alternative.id.as_str()).copied();
                        let tests = tests_by_hit.of(hit);
                        let phases = phases_by_hit.of(hit);
                        let action = action_at(hit);
                        AlternativeResult {
                            id: alternative.id.clone(),
                            label: alternative.label.clone(),
                            covered: !tests.numbers.is_empty(),
                            tests: tests.names.clone(),
                            phases: phases.names.clone(),
                            confidence: confidence(tests, phases, action),
                        }
                    })
                    .collect::<Vec<_>>();
                BranchResult {
                    covered: alternatives.iter().all(|alternative| alternative.covered),
                    meta,
                    alternatives,
                }
            })
            .collect::<Vec<_>>();

        (points, branches)
    };
    let fold = || {
        // Obligations the frontend declined to measure leave the covered/uncovered
        // denominator entirely. Counting them as uncovered would report a
        // measurement gap as a coverage gap — a wrong number, and wrong numbers get
        // trusted. They are reported separately instead, alongside the share of
        // obligations that were measured exactly.
        // Lines are folded from every point, declined ones included, so a file
        // Supercov could not measure still has addressable lines to report a
        // limitation against. Only what was measured decides the line's state and
        // whether it counts. A line gathers its points' test and phase numbers,
        // which sort and deduplicate as numbers.
        let mut line_aggregates = Vec::new();
        line_aggregates.resize_with(places.len(), LineAggregate::default);
        for ((point, place), hit) in manifest.points.iter().zip(&point_places).zip(&point_hits) {
            let aggregate = &mut line_aggregates[*place as usize];
            if declined.contains(&point.id) {
                continue;
            }
            aggregate.measured = true;
            // What the point's result says of it: some test reached it.
            aggregate.covered |= !tests_by_hit.of(*hit).numbers.is_empty();
            aggregate.tests.extend(&tests_by_hit.of(*hit).numbers);
            aggregate.phases.extend(&phases_by_hit.of(*hit).numbers);
            aggregate.has_action |= action_at(*hit);
        }
        line_aggregates
            .into_iter()
            .zip(places)
            .map(|(aggregate, location)| {
                let LineAggregate {
                    covered,
                    measured,
                    tests,
                    phases,
                    has_action: action,
                } = aggregate;
                let tests = tests_by_hit.reached(tests);
                let phases = phases_by_hit.reached(phases);
                // The runners and kinds of the tests that reached it.
                let confidence = confidence(&tests, &phases, action);
                let (runners, kinds) = (&confidence.runners, &confidence.kinds);
                LineResult {
                    file: point_files[location.0 as usize].to_string(),
                    line: location.1,
                    covered,
                    measured,
                    tests: tests.names,
                    runners: runners.clone(),
                    exclusive_kind: (kinds.len() == 1).then(|| kinds[0].clone()),
                    phases: phases.names,
                    kinds: kinds.clone(),
                    confidence,
                }
            })
            .collect::<Vec<_>>()
    };
    let gather_tests = move || {
        let mut test_order = test_order;
        let mut tests_by_id = tests_by_id;
        test_order.sort_by(|left, right| tests_by_id[left].name.cmp(&tests_by_id[right].name));
        // Each test's lines as numbers, for its file's lines.
        let mut test_locations = Vec::with_capacity(test_order.len());
        let tests = test_order
            .into_iter()
            .map(|id| {
                let test = tests_by_id.remove(&id).expect("test order references test");
                let outcome = test.attempts.outcome().to_owned();
                let hits = hit_order.distinct(test.hits);
                let located = lines_of(&hits);
                let lines = located.iter().copied().map(source_line).collect();
                test_locations.push(located);
                TestCoverageResult {
                    id: test.id,
                    name: test.name,
                    file: test.file,
                    title: test.title,
                    retries: test.retries.into_iter().collect(),
                    attempts: test.attempts.by_retry.into_values().collect(),
                    outcome,
                    provenance: test.provenance,
                    role: test.role,
                    attribution: test.attribution,
                    hits: hit_ids.names_of(&hits),
                    decisions: decisions_in_id_order(test.decisions, &slot_ids),
                    lines,
                    duration_ms: (!test.durations.is_empty())
                        .then(|| test.durations.values().sum()),
                }
            })
            .collect::<Vec<_>>();

        let mut test_files = BTreeMap::<
            String,
            (
                BTreeSet<String>,
                BTreeSet<String>,
                BTreeSet<String>,
                Vec<u32>,
            ),
        >::new();
        for (test, located) in tests.iter().zip(test_locations) {
            let aggregate = test_files
                .entry(
                    test.file
                        .clone()
                        .unwrap_or_else(|| "(unknown test file)".into()),
                )
                .or_default();
            aggregate.0.insert(test.id.clone());
            aggregate.1.insert(test.provenance.runner.clone());
            aggregate.2.insert(test.provenance.kind.clone());
            aggregate.3.extend(located);
        }
        let test_files = test_files
            .into_iter()
            .map(|(file, (tests, runners, kinds, mut lines))| {
                ascending(&mut lines, places.len());
                TestFileResult {
                    file,
                    tests: sorted(&tests),
                    runners: sorted(&runners),
                    kinds: sorted(&kinds),
                    lines: lines.into_iter().map(source_line).collect(),
                }
            })
            .collect::<Vec<_>>();

        (tests, test_files)
    };
    let set = crate::metric_selection::MetricSet::recorded(manifest.metrics.as_deref());
    let gather_phases = move || {
        phases.sort_unstable_by(|left, right| {
            left.phase
                .started_at_ms
                .cmp(&right.phase.started_at_ms)
                .then(left.phase.id.cmp(&right.phase.id))
        });
        let mut details = Vec::new();
        for phase in phases {
            if let Some(rows) = &mut rows {
                rows.push(PhaseRow {
                    phase: phase.phase,
                    test: phase.test,
                    lines: lines_of(&phase.hits).len(),
                    vectors: if set.mcdc { phase.decisions.0.len() } else { 0 },
                    events: [
                        phase.explicit_browser_events,
                        phase.inferred_browser_events,
                        phase.explicit_server_events,
                        phase.inferred_server_events,
                    ],
                });
            } else {
                let hits = hit_order.distinct(phase.hits);
                let lines = lines_of(&hits).into_iter().map(source_line).collect();
                details.push(PhaseResult {
                    phase: phase.phase.clone(),
                    test: phase.test,
                    hits: hit_ids.names_of(&hits),
                    decisions: phase.decisions.into_decisions(),
                    lines,
                    browser_events: phase.browser_events,
                    server_events: phase.server_events,
                    explicit_events: phase.explicit_events,
                    inferred_events: phase.inferred_events,
                    explicit_browser_events: phase.explicit_browser_events,
                    inferred_browser_events: phase.inferred_browser_events,
                    explicit_server_events: phase.explicit_server_events,
                    inferred_server_events: phase.inferred_server_events,
                });
            }
        }
        details
    };
    let (decided, (points, branches), lines, (mut tests, test_files), mut phases) =
        std::thread::scope(|scope| {
            let decided = crate::threads::spawn_scoped(scope, decide);
            let measured = crate::threads::spawn_scoped(scope, measure);
            let folded = crate::threads::spawn_scoped(scope, fold);
            let phases = crate::threads::spawn_scoped(scope, gather_phases);
            let tests = gather_tests();
            (
                decided.join().unwrap_or_else(crate::threads::rethrow),
                measured.join().unwrap_or_else(crate::threads::rethrow),
                folded.join().unwrap_or_else(crate::threads::rethrow),
                tests,
                phases.join().unwrap_or_else(crate::threads::rethrow),
            )
        });
    let (mut decisions, outcome_branches) = decided?;
    let mut branches = branches
        .into_iter()
        .chain(outcome_branches)
        .collect::<Vec<_>>();
    // A kind the run did not measure (`--metric`) has no obligation here, so
    // no line, file or test reads as missing it. A run with branches but no
    // MC/DC keeps each decision's two outcomes, which are branches above.
    // Nor does a test or phase: a probe a narrowed run kept anyway -- one a
    // statement is proven by, or every probe of a run that lists mutants --
    // records outcomes and vectors no view reads.
    let left_out = if set.branches {
        HashSet::new()
    } else {
        branches
            .iter()
            .flat_map(|branch| &branch.meta.alternatives)
            .map(|alternative| alternative.id.clone())
            .collect::<HashSet<_>>()
    };
    if !set.mcdc {
        decisions.clear();
        for test in &mut tests {
            test.decisions.clear();
            test.hits.retain(|hit| !left_out.contains(hit.as_str()));
        }
        for phase in &mut phases {
            phase.decisions.clear();
            phase.hits.retain(|hit| !left_out.contains(hit.as_str()));
        }
    }
    if !set.branches {
        branches.clear();
    }
    let total_obligations = decisions.len() + points.len() + branches.len();
    let unmeasured_sites = decisions
        .iter()
        .filter(|result| declined.contains(&result.meta.id))
        .map(|result| UnmeasuredSite {
            file: result.meta.file.clone(),
            line: result.meta.line,
            decision: Some(result.meta.source.clone()),
        })
        .chain(
            points
                .iter()
                .filter(|result| declined.contains(&result.meta.id))
                .map(|result| (&result.meta.file, result.meta.line))
                .chain(
                    branches
                        .iter()
                        .filter(|result| declined.contains(&result.meta.id))
                        .map(|result| (&result.meta.file, result.meta.line)),
                )
                .map(|(file, line)| UnmeasuredSite {
                    file: file.clone(),
                    line,
                    decision: None,
                }),
        )
        .collect::<Vec<_>>();
    let (decisions, points, branches) = if declined.is_empty() {
        (decisions, points, branches)
    } else {
        (
            decisions
                .into_iter()
                .filter(|result| !declined.contains(&result.meta.id))
                .collect::<Vec<_>>(),
            points
                .into_iter()
                .filter(|result| !declined.contains(&result.meta.id))
                .collect::<Vec<_>>(),
            branches
                .into_iter()
                .filter(|result| !declined.contains(&result.meta.id))
                .collect::<Vec<_>>(),
        )
    };
    let measured_obligations = decisions.len() + points.len() + branches.len();
    let mut summary = summary_for_results(&decisions, &points, &branches, &lines, None)?;
    if total_obligations > measured_obligations {
        summary.unmeasured_obligations = Some(total_obligations - measured_obligations);
        // More in total than measured: the total is not zero.
        summary.exact_fraction_pct =
            Some((measured_obligations as f64) * 100.0 / (total_obligations as f64));
    }
    // A limitation that says `"blocking": false` is a declared boundary of
    // the denominator -- a macro the compiler expands, a const context no
    // probe can run in -- not a failure to measure what is inside it. Only a
    // blocking one makes the run incomplete. A limitation that says nothing
    // is blocking, so a frontend that has not been taught the difference
    // keeps its behaviour.
    if manifest.limitations.iter().any(blocking_limitation) {
        summary.coverage_complete = false;
        summary.completeness_blocked = Some(true);
    }

    Ok(CoverageView {
        generated_at: generated_at.into(),
        variant: coverage_model.variant.clone(),
        scope: manifest.scope.clone(),
        model: CoverageModel {
            language: coverage_model.language.clone(),
            name: coverage_model.name.clone(),
            completeness_meaning: coverage_model.completeness_meaning.clone(),
            measured: coverage_model.measured.clone(),
            not_measured: coverage_model.not_measured.clone(),
        },
        integrity: None,
        limitations: manifest.limitations.clone(),
        transport: None,
        summary,
        coverage_by_kind: dimension_coverage(
            "kind", &tests, &decisions, &points, &branches, &lines,
        ),
        coverage_by_runner: dimension_coverage(
            "runner", &tests, &decisions, &points, &branches, &lines,
        ),
        decisions,
        points,
        branches,
        tests,
        test_files,
        phases,
        lines,
        unmeasured_sites,
    })
}

/// Each dimension's row: the decisions, points, branches and lines summarised
/// whole, over the tests of one kind or runner -- what read whole reads in
/// part.
fn dimension_coverage(
    field: &str,
    tests: &[TestCoverageResult],
    decisions: &[DecisionResult],
    points: &[PointResult],
    branches: &[BranchResult],
    lines: &[LineResult],
) -> Vec<DimensionCoverage> {
    let values = tests
        .iter()
        .map(|test| {
            if field == "kind" {
                test.provenance.kind.clone()
            } else {
                test.provenance.runner.clone()
            }
        })
        .collect::<BTreeSet<_>>();
    values
        .into_iter()
        .map(|value| {
            let in_dimension = |test: &&TestCoverageResult| {
                if field == "kind" {
                    test.provenance.kind == value
                } else {
                    test.provenance.runner == value
                }
            };
            // Coverage is summarised over the tests that have coverage of
            // their own. A Go test that called `t.Parallel()` reached real
            // code and contributes no hits, because nothing can say which
            // code -- so counting it here reported a package covered
            // entirely by parallel tests as covered 0%, which is a wrong
            // number rather than a missing one.
            let selected = tests
                .iter()
                .filter(in_dimension)
                .filter(|test| coverage_is_its_own(&test.attribution))
                .map(|test| test.id.clone())
                .collect::<BTreeSet<_>>();
            let counted = tests
                .iter()
                .filter(in_dimension)
                .map(|test| test.id.clone())
                .collect::<BTreeSet<_>>();
            DimensionCoverage {
                kind: (field == "kind").then(|| value.clone()),
                runner: (field == "runner").then(|| value.clone()),
                // Counted whether or not anything could be attributed to
                // them: they ran.
                tests: tests
                    .iter()
                    .filter(|test| counted.contains(&test.id) && test.role == "test")
                    .count(),
                setups: tests
                    .iter()
                    .filter(|test| counted.contains(&test.id) && test.role == "setup")
                    .count(),
                attributed: tests
                    .iter()
                    .filter(|test| selected.contains(&test.id) && test.role == "test")
                    .count(),
                summary: summary_for_results(decisions, points, branches, lines, Some(&selected))
                    .expect("summarised whole above"),
            }
        })
        .collect()
}

/// After validation and weak mutation analysis, the index needs no
/// comparison or logical values. For Node, scoped probes without a phase
/// can only add to a test's set of hits and vectors (never a phase count).
/// Keep the first occurrence of each within one test and retry. Both the
/// passed and failed views include or exclude this whole group. Leave the
/// records themselves in order, even when jobs interleave.
pub(crate) fn prepare_for_index(results: &mut [RawTestResult]) {
    let mut attempts = FastMap::<(String, Option<usize>), Vec<&mut Vec<ServerRecord>>>::default();
    for raw in results {
        for snapshot in raw.runtime.iter_mut().chain(&mut raw.browser) {
            snapshot.logicals = Vec::new();
            snapshot.comparisons = Vec::new();
        }
        if raw.provenance.runner == "node:test" && !raw.server.is_empty() {
            attempts
                .entry((raw_test_id(raw).to_owned(), raw.retry))
                .or_default()
                .push(&mut raw.server);
        }
    }
    for records in attempts.into_values().filter(|group| group.len() > 1) {
        let mut seen = crate::interned::FastSet::default();
        records.into_iter().for_each(|server| {
            server.retain(|record| {
                record.context.phase_id.is_some()
                    || record.context.scope.is_none()
                    || seen.insert(std::sync::Arc::as_ptr(&record.probe))
            });
            server.shrink_to_fit();
        });
    }
}

pub(crate) struct IndexView<'r> {
    pub view: CoverageView,
    pub phases: Vec<PhaseRow<'r>>,
}

pub fn coverage_views(
    request: &CoverageReportRequest,
    views: &[crate::coverage_index::CoverageViewId],
    transport: Option<TransportStats>,
) -> Result<
    impl Iterator<Item = Result<(crate::coverage_index::CoverageViewId, CoverageView), ReportError>>,
    ReportError,
> {
    Ok(views_with_phases(request, views, transport, false)?
        .map(|item| item.map(|(id, built)| (id, built.view))))
}

/// A run's views one at a time, each built when asked for: what the index
/// and a reader of one view need without the three held at once, which was
/// 1.7 GB of a 1,100-test run's re-index.
pub(crate) fn views_with_phases<'r>(
    request: &'r CoverageReportRequest,
    views: &[crate::coverage_index::CoverageViewId],
    transport: Option<TransportStats>,
    for_index: bool,
) -> Result<
    impl Iterator<Item = Result<(crate::coverage_index::CoverageViewId, IndexView<'r>), ReportError>>,
    ReportError,
> {
    check_results(request)?;
    let coverage_model = request
        .coverage_model
        .clone()
        .unwrap_or_else(javascript_coverage_model);
    Ok(views.iter().copied().map(move |id| {
        use crate::coverage_index::CoverageViewId;
        let results = match id {
            CoverageViewId::All => request.raw_results.iter().collect::<Vec<_>>(),
            CoverageViewId::Passed => passing_coverage_results(&request.raw_results),
            CoverageViewId::Failed => failed_coverage_results(&request.raw_results),
        };
        let mut phases = Vec::new();
        let mut view = build_view(
            &request.manifest,
            &results,
            &request.generated_at,
            &coverage_model,
            &mut Interner::default(),
            for_index.then_some(&mut phases),
        )?;
        view.integrity.clone_from(&request.integrity);
        view.transport.clone_from(&transport);
        Ok((id, IndexView { view, phases }))
    }))
}

/// What every analysis of a request first establishes.
fn check_results(request: &CoverageReportRequest) -> Result<(), ReportError> {
    if let Some(scope) = request
        .raw_results
        .iter()
        .filter_map(|raw| raw.scope.as_ref())
        .find(|scope| scope.run_id != request.run_id)
    {
        return Err(ReportError::ScopeMismatch {
            expected: request.run_id.clone(),
            actual: scope.run_id.clone(),
        });
    }
    if request.raw_results.is_empty() {
        return Err(ReportError::NoEvidence(request.run_id.clone()));
    }
    let default_model = javascript_coverage_model();
    let coverage_model = request.coverage_model.as_ref().unwrap_or(&default_model);
    PersistedCoverageModel::from_declaration(coverage_model).map_err(|reason| {
        ReportError::InvalidJson {
            path: "coverage-model.json".into(),
            reason: reason.into(),
        }
    })?;
    Ok(())
}

/// One view of a request's results, built alone: all of them, those that
/// passed, or those that failed, exactly as `analyze_coverage_results` builds
/// that view beside the others. `minimize` reads one view; building all three
/// held two whole copies of a large run's view at once, about 10 GB of
/// Excalidraw's.
pub fn analyze_coverage_view(
    request: &CoverageReportRequest,
    which: crate::coverage_index::CoverageViewId,
) -> Result<CoverageView, ReportError> {
    use crate::coverage_index::CoverageViewId;
    check_results(request)?;
    let default_model = javascript_coverage_model();
    let coverage_model = request.coverage_model.as_ref().unwrap_or(&default_model);
    let results = match which {
        CoverageViewId::All => request.raw_results.iter().collect::<Vec<_>>(),
        CoverageViewId::Passed => passing_coverage_results(&request.raw_results),
        CoverageViewId::Failed => failed_coverage_results(&request.raw_results),
    };
    let mut view = create_coverage_view_with_model(
        &request.manifest,
        &results,
        &request.generated_at,
        coverage_model,
        &mut Interner::default(),
    )?;
    if let Some(integrity) = &request.integrity {
        view.integrity = Some(integrity.clone());
    }
    Ok(view)
}

pub fn analyze_coverage_results(
    request: &CoverageReportRequest,
) -> Result<CoverageReport, ReportError> {
    analyze_views(request)
}

/// One assertion event. Nonnegative references index hits. The complement
/// of a negative reference indexes the decision vectors in snapshot order,
/// as in the archive's eventRuns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct EventRef {
    pub phase: usize,
    pub sequence: i64,
    pub reference: i64,
}

/// Only used between a native test run and publication. Public reports and
/// archive readers get ordinary events. A Rust attempt has a single snapshot.
#[derive(Default)]
pub(crate) struct AttemptEvents(FastMap<ExecutionScope, Vec<EventRef>>);

impl AttemptEvents {
    pub(crate) fn count(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    pub(crate) fn keep(&mut self, raw: &RawTestResult, events: Vec<EventRef>) {
        let key = raw.scope.as_ref().expect("owned attempt has a scope");
        assert!(
            self.0.insert(key.clone(), events).is_none(),
            "duplicate native attempt"
        );
    }
    pub(crate) fn of(&self, raw: &RawTestResult) -> &[EventRef] {
        if self.0.is_empty() {
            return &[];
        }
        &self.0[raw.scope.as_ref().expect("native attempt has a scope")]
    }
    pub(crate) fn take(&mut self, raw: &RawTestResult) -> Vec<EventRef> {
        self.0
            .remove(raw.scope.as_ref().expect("native attempt has a scope"))
            .expect("events stored with attempt")
    }
}

fn analyze_views<'a>(request: &'a CoverageReportRequest) -> Result<CoverageReport, ReportError> {
    check_results(request)?;
    let default_model = javascript_coverage_model();
    let coverage_model = request.coverage_model.as_ref().unwrap_or(&default_model);
    // The three views are built side by side: each reads the same evidence
    // and nothing the others write. Each holds one copy of each id it names.
    // They do not share copies: two threads cloning the same ids contend on
    // their counts, which made each view twice as slow as building it alone.
    let all = request.raw_results.iter().collect::<Vec<_>>();
    let passing = passing_coverage_results(&request.raw_results);
    let failing = failed_coverage_results(&request.raw_results);
    let build = |results: &[&'a RawTestResult]| {
        build_view(
            &request.manifest,
            results,
            &request.generated_at,
            coverage_model,
            &mut Interner::default(),
            None,
        )
    };
    // A run whose every result passed has passing results that are all of
    // them, in the same order (the filter keeps order), so its passed view is
    // the whole view: built again, it was a second whole view's work beside
    // the first, on a large Vitest run 6.5 s of a core.
    let passing_is_all = passing.len() == all.len();
    // A run whose results outside the passed view recorded nothing -- tests
    // it skipped, most often -- has a passed view that is the whole view
    // without those tests: built again, it was the work of a second whole
    // view beside the first, 35 billion instructions of Excalidraw's run,
    // which skips 48 of its 7,052 tests.
    let left_out = if passing_is_all {
        Some(BTreeSet::new())
    } else {
        silent_left_out(&request.raw_results, &passing)
    };
    let (view, passed, failed) = std::thread::scope(|scope| {
        let passed = left_out
            .is_none()
            .then(|| crate::threads::spawn_scoped(scope, || build(&passing)));
        let failed = crate::threads::spawn_scoped(scope, || build(&failing));
        let view = build(&all);
        (
            view,
            passed.map(|passed| passed.join().unwrap_or_else(crate::threads::rethrow)),
            failed.join().unwrap_or_else(crate::threads::rethrow),
        )
    });
    // The passing and failing results are the whole view's, fewer of them:
    // what built whole builds in part.
    let view = view?;
    let passed = match (passed, &left_out) {
        (Some(passed), _) => passed.expect("built whole above"),
        (None, left_out) => {
            view_without(&view, left_out.as_ref().expect("left out when not built"))
        }
    };
    let failed = failed.expect("built whole above");
    let execution = match request.test_exit_code {
        ExitCodeInput::Missing => None,
        ExitCodeInput::Present(test_exit_code) => Some(ExecutionResult {
            valid: test_exit_code == Some(0),
            test_exit_code,
        }),
    };
    let mut view = view;
    let mut passed = passed;
    let mut failed = failed;
    if let Some(integrity) = &request.integrity {
        view.integrity = Some(integrity.clone());
        passed.integrity = Some(integrity.clone());
        failed.integrity = Some(integrity.clone());
    }
    Ok(CoverageReport {
        view,
        execution,
        filters: CoverageFilters { passed, failed },
        mutation: None,
    })
}

/// The tests of the results outside `passing` (a subsequence of `results`,
/// in order) when none of those results recorded anything -- no phase, no
/// snapshot, no server record -- and none of their tests has a result in
/// `passing`: the whole view without those tests is then the passed view.
fn silent_left_out<'a>(
    results: &'a [RawTestResult],
    passing: &[&RawTestResult],
) -> Option<BTreeSet<&'a str>> {
    let mut kept = passing.iter().peekable();
    let left_out = results
        .iter()
        .filter(|raw| kept.next_if(|kept| std::ptr::eq(**kept, *raw)).is_none())
        .map(|raw| {
            (raw.phases.is_empty()
                && raw.runtime.is_empty()
                && raw.browser.is_empty()
                && raw.server.is_empty())
            .then(|| raw_test_id(raw))
        })
        .collect::<Option<BTreeSet<_>>>()?;
    let passing_tests = passing
        .iter()
        .map(|raw| raw_test_id(raw))
        .collect::<HashSet<_>>();
    left_out
        .iter()
        .all(|test| !passing_tests.contains(test))
        .then_some(left_out)
}

/// `view` without the tests `left_out`, which recorded nothing: as
/// `create_coverage_view_with_model` builds it from the results of the other
/// tests. What no test of `left_out` reached -- every obligation, line and
/// phase -- is the same; its tests, test files and kind and runner rows are
/// those of the tests left. Its large parts are copied side by side: one
/// after another, copying Excalidraw's whole view took 1.5 s.
fn view_without(view: &CoverageView, left_out: &BTreeSet<&str>) -> CoverageView {
    let (decisions, points, branches, lines, phases, tests) = std::thread::scope(|scope| {
        let decisions = crate::threads::spawn_scoped(scope, || view.decisions.clone());
        let points = crate::threads::spawn_scoped(scope, || view.points.clone());
        let branches = crate::threads::spawn_scoped(scope, || view.branches.clone());
        let lines = crate::threads::spawn_scoped(scope, || view.lines.clone());
        let phases = crate::threads::spawn_scoped(scope, || view.phases.clone());
        let tests = view
            .tests
            .iter()
            .filter(|test| !left_out.contains(test.id.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        (
            decisions.join().unwrap_or_else(crate::threads::rethrow),
            points.join().unwrap_or_else(crate::threads::rethrow),
            branches.join().unwrap_or_else(crate::threads::rethrow),
            lines.join().unwrap_or_else(crate::threads::rethrow),
            phases.join().unwrap_or_else(crate::threads::rethrow),
            tests,
        )
    });
    let (test_files, coverage_by_kind, coverage_by_runner) = if left_out.is_empty() {
        (
            view.test_files.clone(),
            view.coverage_by_kind.clone(),
            view.coverage_by_runner.clone(),
        )
    } else {
        let by_id = tests
            .iter()
            .map(|test| (test.id.as_str(), test))
            .collect::<FastMap<_, _>>();
        // A test file's lines are its tests' lines, and those left out have
        // none.
        let test_files = view
            .test_files
            .iter()
            .filter_map(|file| {
                let kept = file
                    .tests
                    .iter()
                    .filter(|test| !left_out.contains(test.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                let of_kept = |trait_of: fn(&TestCoverageResult) -> &String| {
                    let values = kept
                        .iter()
                        .map(|test| trait_of(by_id[test.as_str()]).clone())
                        .collect::<BTreeSet<_>>();
                    sorted(&values)
                };
                if kept.is_empty() {
                    return None;
                }
                let (runners, kinds) = (
                    of_kept(|test| &test.provenance.runner),
                    of_kept(|test| &test.provenance.kind),
                );
                Some(TestFileResult {
                    file: file.file.clone(),
                    tests: kept,
                    runners,
                    kinds,
                    lines: file.lines.clone(),
                })
            })
            .collect::<Vec<_>>();
        let dimension =
            |field| dimension_coverage(field, &tests, &decisions, &points, &branches, &lines);
        (test_files, dimension("kind"), dimension("runner"))
    };
    CoverageView {
        generated_at: view.generated_at.clone(),
        variant: view.variant.clone(),
        scope: view.scope.clone(),
        model: view.model.clone(),
        integrity: view.integrity.clone(),
        limitations: view.limitations.clone(),
        transport: view.transport.clone(),
        summary: view.summary.clone(),
        coverage_by_kind,
        coverage_by_runner,
        decisions,
        points,
        branches,
        tests,
        test_files,
        phases,
        lines,
        unmeasured_sites: view.unmeasured_sites.clone(),
    }
}

/// Parse each entry on its own, on every core, keeping their order. Every
/// test's record is a JSON document of its own: one after another they were a
/// fifth of re-indexing a 1,100-test run. Each worker takes the next entry
/// when it is done with one: entries run from bytes to tens of megabytes, and
/// an equal share of them each left one worker parsing long after the rest.
/// What fails is the first entry, in order, that fails.
fn parse_in_parallel<T: Send, E: Sync>(
    entries: &[E],
    parse: impl Fn(&E) -> Result<Vec<T>, ReportError> + Sync,
) -> Result<Vec<T>, ReportError> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(entries.len().div_ceil(4))
        .max(1);
    if threads == 1 {
        return entries.iter().try_fold(Vec::new(), |mut parsed, entry| {
            parsed.extend(parse(entry)?);
            Ok(parsed)
        });
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (parse, next) = (&parse, &next);
    let mut parts = std::thread::scope(|scope| {
        let handles = (0..threads)
            .map(|_| {
                crate::threads::spawn_scoped(scope, move || {
                    let mut parts = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(entry) = entries.get(index) else {
                            break parts;
                        };
                        let part = parse(entry);
                        let failed = part.is_err();
                        parts.push((index, part));
                        // Those after it are not needed; others may still
                        // fail before it.
                        if failed {
                            break parts;
                        }
                    }
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_else(crate::threads::rethrow))
            .collect::<Vec<_>>()
    });
    parts.sort_unstable_by_key(|(index, _)| *index);
    parts
        .into_iter()
        .try_fold(Vec::new(), |mut parsed, (_, part)| {
            parsed.extend(part?);
            Ok(parsed)
        })
}

fn parse_entry<T: for<'de> Deserialize<'de>>(
    entry: &EvidenceArchiveEntry,
) -> Result<T, ReportError> {
    serde_json::from_slice(&entry.contents).map_err(|error| ReportError::InvalidJson {
        path: entry.path.clone(),
        reason: error.to_string(),
    })
}

/// A single worker journal can be larger than the entire parse batch.
/// Split only between records, retaining file order and original line
/// numbers. A malformed entry must still fail before any later entry.
fn parse_json_lines<'a, T: Send + for<'de> Deserialize<'de>>(
    entries: impl Iterator<Item = &'a EvidenceArchiveEntry>,
) -> Result<Vec<T>, ReportError> {
    let mut groups = Vec::new();
    for entry in entries {
        let bytes = entry.contents.as_slice();
        let mut start = 0;
        let mut first = 0;
        for (index, end) in memchr::memchr_iter(b'\n', bytes).enumerate() {
            if end - start >= 512 * 1024 && end + 1 < bytes.len() {
                groups.push((entry, first, &bytes[start..=end]));
                start = end + 1;
                first = index + 1;
            }
        }
        groups.push((entry, first, &bytes[start..]));
    }
    parse_in_parallel(&groups, |&(entry, first, bytes)| {
        let invalid = |reason| ReportError::InvalidJson {
            path: entry.path.clone(),
            reason,
        };
        if !entry.contents.ends_with(b"\n") {
            return Err(invalid(
                "recognized JSONL evidence must end with a newline".into(),
            ));
        }
        if entry.contents.len() == 1 {
            return Err(invalid(
                "recognized JSONL evidence must contain at least one record".into(),
            ));
        }
        bytes[..bytes.len() - 1]
            .split(|byte| *byte == b'\n')
            .enumerate()
            .map(|(index, line)| {
                let number = first + index + 1;
                if line.is_empty() {
                    return Err(invalid(format!("blank JSONL record at line {number}")));
                }
                serde_json::from_slice(line).map_err(|error| {
                    invalid(format!("invalid JSONL record at line {number}: {error}"))
                })
            })
            .collect()
    })
}

/// Server evidence is appended by application processes Supercov does not
/// control — including pool VMs restored from one snapshot, whose clones can
/// tear a shared shard. A torn line is one lost record, not a lost run: it is
/// skipped and counted, and the report says so through the existing
/// CORRUPT_EVIDENCE_RECORDS diagnostic and the blocking-limitation total.
struct TolerantJsonLines<T> {
    records: Vec<T>,
    corrupt_records: usize,
    corrupt_files: usize,
}

impl<T> TolerantJsonLines<T> {
    /// A file's: `line` adds a line's records, and says whether it could.
    fn read(contents: &[u8], mut line: impl FnMut(&[u8], &mut Vec<T>) -> bool) -> Self {
        let mut records = Vec::new();
        let mut corrupt_records = 0;
        for text in contents.split(|byte| *byte == b'\n') {
            let held = records.len();
            if !text.is_empty() && !line(text, &mut records) {
                records.truncate(held);
                corrupt_records += 1;
            }
        }
        Self {
            records,
            corrupt_records,
            corrupt_files: usize::from(corrupt_records > 0),
        }
    }

    /// Several files', in their order.
    fn all(files: impl IntoIterator<Item = Self>) -> Self {
        let mut all = Self {
            records: Vec::new(),
            corrupt_records: 0,
            corrupt_files: 0,
        };
        for file in files {
            all.records.extend(file.records);
            all.corrupt_records += file.corrupt_records;
            all.corrupt_files += file.corrupt_files;
        }
        all
    }
}

/// A record's hash, its scope left out: the records compared are those of
/// one result, which share it.
fn record_hash(record: &ServerRecord) -> u64 {
    use std::hash::{BuildHasher as _, Hash as _, Hasher as _};
    let mut hasher = crate::interned::FastHash::default().build_hasher();
    record.record_type.hash(&mut hasher);
    record.vector.hash(&mut hasher);
    record.id.hash(&mut hasher);
    record.context.timestamp_ms.hash(&mut hasher);
    record.context.phase_id.hash(&mut hasher);
    record.context.request.hash(&mut hasher);
    record.outcome.hash(&mut hasher);
    hasher.finish()
}

/// A server journal's records. A line is the log of a turn of its process, or
/// one record, as releases up to 5.2.13 wrote each. An attempt's file names its
/// scope on a writer's first line only, and each line without one is of the
/// attempt of the line before it in the same file.
fn read_server_journal(contents: &[u8]) -> TolerantJsonLines<ServerRecord> {
    let mut current = None;
    TolerantJsonLines::read(contents, |line, records| {
        let Ok(mut record) = serde_json::from_slice::<ServerRecord>(line) else {
            return serde_json::from_slice::<ServerLogLine>(line)
                .is_ok_and(|line| line.log.read(&current, records).is_ok());
        };
        match &record.context.scope {
            Some(scope) => current = Some(scope.clone()),
            None => std::sync::Arc::make_mut(&mut record.context)
                .scope
                .clone_from(&current),
        }
        records.push(record);
        true
    })
}

/// The values each test's server records hold, as the snapshot of its
/// values a test process writes: the `comparison` and `logical` records of a
/// process that records values become one snapshot of `comparisons` and
/// `logicals`, read as a test process's are. Its hits and decisions stay
/// records, and so does the writer's note that it records values.
fn fold_server_values(raw_results: &mut [RawTestResult]) -> Result<(), ReportError> {
    for raw in raw_results.iter_mut() {
        let mut comparisons = BTreeMap::<String, BTreeSet<String>>::new();
        let mut logicals = BTreeMap::<String, BTreeSet<(bool, bool)>>::new();
        let mut folded = false;
        let mut outcomes = crate::interned::FastSet::default();
        for record in &raw.server {
            let kind = record.record_type.as_str();
            if kind != "comparison" && kind != "logical" {
                continue;
            }
            folded = true;
            if raw.server.len() >= SERVER_BLOCK_SIZE
                && !outcomes.insert(std::sync::Arc::as_ptr(&record.probe))
            {
                continue;
            }
            let (Some(id), Some(outcome)) = (&record.id, &record.outcome) else {
                return Err(ReportError::InvalidServerRecord(format!(
                    "{kind} without its id or outcome"
                )));
            };
            if kind == "comparison" {
                comparisons
                    .entry(id.clone())
                    .or_default()
                    .insert(outcome.clone());
                continue;
            }
            let Some(LogicalVector { right, truthy }) = selection(outcome) else {
                return Err(ReportError::InvalidServerRecord(format!(
                    "logical outcome {outcome}"
                )));
            };
            logicals
                .entry(id.clone())
                .or_default()
                .insert((right, truthy));
        }
        // A test whose server recorded no value keeps its snapshots as they
        // were.
        if !folded {
            continue;
        }
        raw.server
            .retain(|record| !matches!(record.record_type.as_str(), "comparison" | "logical"));
        raw.runtime.push(RuntimeSnapshot {
            logicals: logicals
                .into_iter()
                .map(|(id, vectors)| LogicalSnapshot {
                    id,
                    vectors: vectors
                        .into_iter()
                        .map(|(right, truthy)| LogicalVector { right, truthy })
                        .collect(),
                })
                .collect(),
            comparisons: comparisons
                .into_iter()
                .map(|(id, outcomes)| ComparisonSnapshot {
                    id,
                    outcomes: outcomes.into_iter().collect(),
                })
                .collect(),
            ..RuntimeSnapshot::default()
        });
    }
    Ok(())
}

fn is_mcdc_result(path: &str) -> bool {
    path == "mcdc.json" || path.ends_with("/mcdc.json")
}

fn is_mcdc_journal(path: &str) -> bool {
    path == "mcdc.jsonl" || path.ends_with(".mcdc.jsonl")
}

pub fn analyze_coverage_archive(
    request: &ArchiveReportRequest,
) -> Result<CoverageReport, ReportError> {
    let (_, normalized, transport, _, mutation) = archive_request(request)?;
    finish_archive_analysis(normalized, transport, mutation)
}

/// One view of a stored run's evidence (`analyze_coverage_view`), with what
/// its processes reported, as `analyze_coverage_archive` gives each of its
/// views.
pub fn analyze_coverage_archive_view(
    request: &ArchiveReportRequest,
    which: crate::coverage_index::CoverageViewId,
) -> Result<CoverageView, ReportError> {
    let (_, normalized, transport, _, _) = archive_request(request)?;
    let view = analyze_coverage_view(&normalized, which).map(|mut view| {
        view.transport = Some(transport);
        view
    });
    crate::threads::background(move || drop(normalized));
    view
}

impl CoverageReport {
    /// The view `which` names.
    pub fn view_of(&self, which: crate::coverage_index::CoverageViewId) -> &CoverageView {
        use crate::coverage_index::CoverageViewId;
        match which {
            CoverageViewId::All => &self.view,
            CoverageViewId::Passed => &self.filters.passed,
            CoverageViewId::Failed => &self.filters.failed,
        }
    }
}

fn finish_archive_analysis(
    normalized: CoverageReportRequest,
    transport: TransportStats,
    mutation: Option<crate::coverage_index::MutationResults>,
) -> Result<CoverageReport, ReportError> {
    let report = analyze_views(&normalized).map(|mut report| {
        report.mutation = mutation;
        report.view.transport = Some(transport.clone());
        report.filters.passed.transport = Some(transport.clone());
        report.filters.failed.transport = Some(transport);
        report
    });
    // Every test's records, gigabytes of small allocations on a large run:
    // the views hold what they need, and freeing the rest is nobody's wait.
    // It took 2 to 5 s of a 1,100-test run's re-index.
    crate::threads::background(move || drop(normalized));
    report
}

/// A stored run's evidence as the request its views are built from, with the
/// frontend that declared it, what its processes reported, the digest of the
/// archive bytes it was read from, and its mutants' verdicts.
pub fn archive_request(
    request: &ArchiveReportRequest,
) -> Result<
    (
        FrontendRunDeclaration,
        CoverageReportRequest,
        TransportStats,
        crate::evidence_archive::ArchiveDigest,
        Option<crate::coverage_index::MutationResults>,
    ),
    ReportError,
> {
    archive_request_from(request, None, |visit| {
        crate::evidence_archive::read_archive_each(
            Path::new(&request.archive_path),
            |_| true,
            visit,
        )
    })
    .map(|(frontend, normalized, transport, digest, mutation, _)| {
        (frontend, normalized, transport, digest, mutation)
    })
}

/// A stored run's tests and the mutants it listed, for the strong pass to
/// plan from: each test's records as the views read them (server work
/// credited, places resolved), and every listed mutant with its links.
/// `None` for the mutants when the run listed none.
pub(crate) fn archive_tests_and_mutants(
    request: &ArchiveReportRequest,
) -> Result<ArchiveTestsAndMutants, ReportError> {
    let mut workers = NodeTestProcesses::default();
    let (_, normalized, _, _, _, listed) =
        archive_request_from(request, Some(&mut workers), |visit| {
            crate::evidence_archive::read_archive_each(
                Path::new(&request.archive_path),
                |_| true,
                visit,
            )
        })?;
    let points = mutation_sites(&normalized.manifest);
    Ok((normalized.raw_results, listed, points, workers))
}

/// Each measured file's point ids, including the branch arms used to
/// link mutants, whether listed during a run or later from its archive.
pub(crate) fn mutation_sites(manifest: &CoverageManifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut points = BTreeMap::<String, BTreeSet<String>>::new();
    for point in &manifest.points {
        points
            .entry(point.file.clone())
            .or_default()
            .insert(point.id.clone());
    }
    // A Rust mutant is also linked to the arm it deletes and the guard it
    // forces, where the run measured them.
    for decision in &manifest.decisions {
        if decision.file.ends_with(".rs") {
            points
                .entry(decision.file.clone())
                .or_default()
                .insert(decision.id.clone());
        }
    }
    for branch in &manifest.branches {
        // C# uses the null arm to decide whether a ?? fallback ran.
        if branch.file.ends_with(".rs") || branch.file.ends_with(".cs") {
            let ids = points.entry(branch.file.clone()).or_default();
            ids.extend(
                branch
                    .alternatives
                    .iter()
                    .map(|alternative| alternative.id.clone()),
            );
        }
    }
    points
}

/// A run's tests, its mutants where it listed them, and each measured file's
/// point ids.
pub(crate) type ArchiveTestsAndMutants = (
    Vec<RawTestResult>,
    Option<crate::js_mutant_links::MutantsFile>,
    BTreeMap<String, BTreeSet<String>>,
    NodeTestProcesses,
);

/// Timing and the files that reached each point outside a test. Only used
/// for selection. None of this work is credited to a particular test.
#[derive(Default)]
pub(crate) struct NodeTestProcesses {
    pub wall_ms: BTreeMap<String, u64>,
    pub files_by_point: BTreeMap<String, BTreeSet<String>>,
}

impl NodeTestProcesses {
    fn read(
        &mut self,
        entries: &[EvidenceArchiveEntry],
        results: &[RawTestResult],
        writers: &BTreeMap<&str, Vec<&EvidenceArchiveEntry>>,
        processes: &[Vec<ServerRecord>],
        tables: &BTreeMap<String, ProbeTableIds>,
    ) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ProcessTime {
            worker: Option<String>,
            file: String,
            duration_ms: u64,
            background: Option<String>,
        }
        let mut files = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut ambiguous = false;
        for entry in entries {
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            // The processes of a host share a file, whose lines name them.
            // One of a container or a guest has its own, as each process
            // had in older runs, where its name alone tells whose it is.
            let Some(own) = name
                .strip_prefix("node-test-process")
                .and_then(|rest| rest.strip_suffix(".jsonl"))
            else {
                continue;
            };
            for timing in entry
                .contents
                .split(|byte| *byte == b'\n')
                .filter_map(|line| serde_json::from_slice::<ProcessTime>(line).ok())
            {
                let wall = self.wall_ms.entry(timing.file.clone()).or_default();
                *wall = (*wall).max(timing.duration_ms);
                if let Some(writer) = timing.background {
                    ambiguous |= owners
                        .insert(format!("server/background/{writer}"), timing.file.clone())
                        .is_some();
                }
                let worker = timing.worker.unwrap_or_else(|| format!("node:test{own}"));
                ambiguous |= files.insert(worker, timing.file).is_some();
            }
        }

        // Match the exact worker token on every attempt. A test registered
        // from an imported file, a separate server or a merged run without
        // its original writer names must keep the ordinary broad selection.
        // Every reported journal must be present. Otherwise a single
        // intact writer could make a second worker look unrelated.
        if ambiguous || owners.len() != writers.len() {
            return;
        }
        let mut tested = BTreeSet::new();
        for raw in results {
            let Some(file) = raw.scope.as_ref().and_then(|s| files.get(&s.worker_id)) else {
                return;
            };
            if raw.provenance.runner != "node:test" || raw.test_file.as_ref() != Some(file) {
                return;
            }
            if raw.role == "test" {
                tested.insert(file);
            }
        }
        let places = probe_places(tables);
        let mut by_point = BTreeMap::<String, BTreeSet<String>>::new();
        for (paths, records) in writers.values().zip(processes) {
            let [path] = paths.as_slice() else { return };
            let Some(file) = owners.get(&path.path).filter(|file| tested.contains(*file)) else {
                return;
            };
            for record in records {
                if record.context.request.is_some()
                    || record.context.scope.is_some()
                    || record.record_type == "served"
                {
                    return;
                }
                if record.record_type == "hit" {
                    let Some(mut id) = record.id.clone() else {
                        return;
                    };
                    for follower in places.resolve_point(&mut id) {
                        by_point
                            .entry((*follower).to_owned())
                            .or_default()
                            .insert(file.clone());
                    }
                    by_point.entry(id).or_default().insert(file.clone());
                }
            }
            if records.is_empty() {
                return;
            }
        }
        self.files_by_point = by_point;
    }
}

/// The file beside a run's evidence archive that holds the mutants
/// `supercov mutants` listed from its sources, when the run itself listed
/// none.
pub const LISTED_MUTANTS_FILE: &str = "mutants-listed.json";

/// The mutants listed beside the archive at `archive_path`, if any.
fn listed_beside(archive_path: impl AsRef<Path>) -> Option<crate::js_mutant_links::MutantsFile> {
    let bytes = std::fs::read(archive_path.as_ref().with_file_name(LISTED_MUTANTS_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// What ran with no test running is in no test kind's row: `--kind unit`
/// leaves it out, and `minimize` with it. Releases before 4.14.0 stored what
/// Python and Ruby ran while loading under the kind `unit`, and an imported
/// Python coverage report's under `unknown`; their runs read as
/// later ones do.
fn file_background_under_its_own_kind(raw_results: &mut [RawTestResult]) {
    for raw in raw_results {
        if raw.role == "background" {
            raw.provenance.kind = "background".into();
        }
    }
}

/// `archive_request`, from entries `read` hands to the visitor in the
/// archive's order.
#[allow(clippy::type_complexity)]
fn archive_request_from<D>(
    request: &ArchiveReportRequest,
    planning: Option<&mut NodeTestProcesses>,
    read: impl FnOnce(
        &mut dyn FnMut(
            EvidenceArchiveEntry,
        ) -> Result<(), crate::evidence_archive::EvidenceArchiveError>,
    ) -> Result<D, crate::evidence_archive::EvidenceArchiveError>,
) -> Result<
    (
        FrontendRunDeclaration,
        CoverageReportRequest,
        TransportStats,
        D,
        Option<crate::coverage_index::MutationResults>,
        Option<crate::js_mutant_links::MutantsFile>,
    ),
    ReportError,
> {
    // Every test's record is parsed as it is read, a batch at a time, and its
    // bytes dropped: holding the decompressed archive whole beside what was
    // parsed from it was a gigabyte of a 1,100-test run's 3.6 GB.
    const BATCH: usize = 256;
    // Journal sizes vary by orders of magnitude. An entry count alone
    // can put gigabytes of parsed results in one batch.
    const BATCH_BYTES: usize = 32 << 20;
    let mut pending = 0;
    let mut probes = crate::interned::FastSet::<std::sync::Arc<ServerProbe>>::default();
    let mut share = |record: &mut ServerRecord| {
        if let Some(shared) = probes.get(&record.probe) {
            record.probe = shared.clone();
        } else {
            probes.insert(record.probe.clone());
        }
    };
    let mut append = |parsed: Vec<RawTestResult>, into: &mut Vec<RawTestResult>| {
        for mut raw in parsed {
            // The writer's own table already interns its probes. Avoid
            // hashing and retaining those same allocations again per event.
            let small = raw.server.len() < SERVER_BLOCK_SIZE;
            for record in &mut raw.server {
                if small || std::sync::Arc::strong_count(&record.probe) == 1 {
                    share(record);
                }
            }
            into.push(raw);
        }
    };
    // A journal can precede its test in path order. Keep it compressed
    // until the results have established which attempt owns its scope.
    let mut scoped = Vec::new();
    let mut entries = Vec::new();
    let mut raw_results = Vec::new();
    let mut journal_results = Vec::new();
    let mut results = Vec::new();
    let mut journals = Vec::new();
    let mut failure = None;
    let mut flush = |results: Vec<EvidenceArchiveEntry>,
                     journals: Vec<EvidenceArchiveEntry>,
                     failure: &mut Option<ReportError>| {
        if failure.is_some() {
            return;
        }
        let parsed = parse_in_parallel(&results.iter().collect::<Vec<_>>(), |entry| {
            Ok(vec![parse_entry::<RawTestResult>(entry)?])
        })
        .and_then(|parsed| {
            append(parsed, &mut raw_results);
            parse_json_lines::<RawTestResult>(journals.iter())
        });
        match parsed {
            Ok(parsed) => append(parsed, &mut journal_results),
            Err(error) => *failure = Some(error),
        }
    };
    // Let the archive reader inflate the next batch while the parser
    // consumes this one. A rendezvous holds no queue of expanded data.
    // The parser sees the batches in archive order, including failures.
    let (digest, failure) = std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::sync_channel(0);
        let parse = crate::threads::spawn_scoped(scope, move || {
            for (results, journals) in receive {
                flush(results, journals, &mut failure);
            }
            failure
        });
        let digest = read(&mut |entry| {
            if is_mcdc_result(&entry.path) {
                pending += entry.contents.len();
                results.push(entry);
            } else if is_mcdc_journal(&entry.path) {
                pending += entry.contents.len();
                journals.push(entry);
            } else if entry.path.starts_with("server/")
                && !entry.path.starts_with("server/background/")
                && entry.path.ends_with(".jsonl")
            {
                scoped.push(crate::evidence_archive::PackedEntry::new(&entry.contents));
            } else {
                entries.push(entry);
            }
            if results.len() + journals.len() >= BATCH || pending >= BATCH_BYTES {
                pending = 0;
                send.send((std::mem::take(&mut results), std::mem::take(&mut journals)))
                    .expect("parser reads every batch");
            }
            Ok(())
        });
        if results.len() + journals.len() != 0 {
            send.send((results, journals))
                .expect("parser reads through the final batch");
        }
        drop(send);
        let failure = parse.join().unwrap_or_else(crate::threads::rethrow);
        let digest = digest.map_err(|error| ReportError::InvalidArchive(error.to_string()))?;
        Ok::<_, ReportError>((digest, failure))
    })?;
    if let Some(error) = failure {
        return Err(error);
    }
    raw_results.extend(journal_results);
    file_background_under_its_own_kind(&mut raw_results);
    // A read archive holds its manifest, declaration and model, or it is
    // refused as it is read.
    let held = |path: &str| {
        entries
            .iter()
            .find(|entry| entry.path == path)
            .expect("a read archive holds its manifest, declaration and model")
    };
    let mut manifest = parse_entry::<CoverageManifest>(held("manifest.json"))?;
    // The kinds a narrowed run measured (`--metric`); every kind where the
    // archive names none.
    if let Some(entry) = entries
        .iter()
        .find(|entry| entry.path == crate::evidence_archive::METRICS_ENTRY)
    {
        manifest.metrics = Some(parse_entry::<Vec<String>>(entry)?);
    }

    // Each server record joins the first result with its scope, once. A
    // linear search per record and a linear duplicate check per result made
    // this quadratic: supergateway's e2e servers spent most of a 20 s report
    // preparation, and of publication, comparing scopes.
    let mut by_scope = std::collections::HashMap::<&ExecutionScope, usize>::new();
    for (index, raw) in raw_results.iter().enumerate() {
        if let Some(scope) = &raw.scope {
            by_scope.entry(scope).or_insert(index);
        }
    }
    let by_scope: std::collections::HashMap<ExecutionScope, usize> = by_scope
        .into_iter()
        .map(|(scope, index)| (scope.clone(), index))
        .collect();
    // A record is compared as itself, by its hash and then in full, not as
    // the JSON it would write, and is moved into its result: serializing
    // each was most of the join on a large run.
    // A writer's note that it records values is no record of work.
    let work = |records: &[ServerRecord]| {
        records
            .iter()
            .filter(|record| record.record_type != SERVER_VALUES_RECORD)
            .count()
    };
    // A completed Node attempt can transport the events directly in its
    // result. Count them once, then use the same values header as the
    // standalone journal. Later writes still join in their original order.
    let mut scoped_server_records = 0;
    for raw in &mut raw_results {
        if let [header, events @ ..] = raw.server.as_mut_slice()
            && header.record_type == "inline-values"
        {
            scoped_server_records += events.len();
            std::sync::Arc::make_mut(&mut header.probe).record_type = SERVER_VALUES_RECORD.into();
        }
    }
    let mut scoped_corrupt_records = 0;
    let mut scoped_corrupt_files = 0;
    // A file's records are together and share its scope: the result they
    // join is looked up when the scope changes.
    let mut last: Option<(ExecutionScope, usize)> = None;
    let mut next_inline = 0;
    // A file is never split: a record without a scope has its file's. The
    // files are many, a test's attempt each, and parsed side by side, in order.
    for chunk in scoped.chunks(32) {
        // Recreate a result's lookup from its retained records if a later
        // batch names it again. Earlier batches need no resident index.
        let mut seen = FastMap::<usize, FastMap<u64, Vec<usize>>>::default();
        let batch = TolerantJsonLines::all(
            parse_in_parallel(chunk, |entry| {
                Ok(vec![read_server_journal(&entry.unpack())])
            })
            .expect("a file's parse never fails: a corrupt record is counted"),
        );
        scoped_server_records += work(&batch.records);
        scoped_corrupt_records += batch.corrupt_records;
        scoped_corrupt_files += batch.corrupt_files;
        for mut record in batch.records {
            let Some(scope) = record.context.scope.as_deref() else {
                continue;
            };
            let index = match &last {
                Some((last_scope, index)) if last_scope == scope => *index,
                _ => {
                    let Some(&index) = by_scope.get(scope) else {
                        continue;
                    };
                    last = Some((scope.clone(), index));
                    next_inline = 0;
                    index
                }
            };
            let server = &mut raw_results[index].server;
            // A runner can copy the journal into its test record before
            // the server finishes. Compare that prefix in order. Only
            // out-of-order work and later arrivals need a lookup table.
            if server.get(next_inline) == Some(&record) {
                next_inline += 1;
                continue;
            }
            let known = seen.entry(index).or_insert_with(|| {
                let mut known = FastMap::<u64, Vec<usize>>::default();
                for (position, existing) in server.iter().enumerate() {
                    known
                        .entry(record_hash(existing))
                        .or_default()
                        .push(position);
                }
                known
            });
            // The records of one hash are compared in full: the same hash is
            // almost always the same record, and never taken for it.
            let positions = known.entry(record_hash(&record)).or_default();
            if positions.iter().any(|position| server[*position] == record) {
                continue;
            }
            positions.push(server.len());
            share(&mut record);
            server.push(record);
        }
    }
    drop(by_scope);
    drop(scoped);
    drop(probes);

    // Background evidence by the process that wrote it: `<writer>-<n>.jsonl`.
    let mut writers = BTreeMap::<&str, Vec<&EvidenceArchiveEntry>>::new();
    for entry in entries.iter().filter(|entry| {
        entry.path.starts_with("server/background/") && entry.path.ends_with(".jsonl")
    }) {
        let name = &entry.path["server/background/".len()..entry.path.len() - ".jsonl".len()];
        let writer = name
            .rsplit_once('-')
            .filter(|(_, sequence)| sequence.chars().all(|c| c.is_ascii_digit()))
            .map_or(name, |(writer, _)| writer);
        writers.entry(writer).or_default().push(entry);
    }
    let mut background_corrupt_records = 0;
    let mut background_corrupt_files = 0;
    let mut background_server_records = 0;
    let mut processes = Vec::new();
    for files in writers.values() {
        let parsed = TolerantJsonLines::all(
            files
                .iter()
                .map(|entry| read_server_journal(&entry.contents)),
        );
        background_corrupt_records += parsed.corrupt_records;
        background_corrupt_files += parsed.corrupt_files;
        // Transport counts records as received. Attribution can move a
        // request to a test or coalesce two writers' hits when their clocks
        // happen to agree. Neither changes how many records came back.
        background_server_records += parsed
            .records
            .iter()
            .filter(|record| {
                !matches!(record.record_type.as_str(), SERVER_VALUES_RECORD | "served")
            })
            .count();
        processes.push(parsed.records);
    }
    // The run declares its background runner whenever a process wrote
    // background evidence, so the runner stays though everything in it was
    // credited to a test or was only a note of what a server served.
    let keep_listed = planning.is_some();
    if let Some(planning) = planning {
        planning.read(
            &entries,
            &raw_results,
            &writers,
            &processes,
            &manifest.probe_tables,
        );
        if background_corrupt_records + scoped_corrupt_records != 0 {
            planning.files_by_point.clear();
        }
    }
    let had_background = !processes.is_empty();
    let background_records = credit_by_time(&mut raw_results, processes);
    if had_background {
        raw_results.push(RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(format!("background:{}", request.run_id)),
            scope: None,
            test: "Background / unattributed".into(),
            test_file: None,
            title: Some("Background / unattributed".into()),
            retry: None,
            status: Some("unknown".into()),
            expected_status: None,
            flaky: false,
            provenance: TestProvenance {
                runner: "background".into(),
                kind: "background".into(),
                project: None,
                source: "explicit".into(),
                tags: Vec::new(),
            },
            role: "background".into(),
            attribution: ATTRIBUTION_EXACT.into(),
            phases: vec![],
            runtime: vec![],
            browser: vec![],
            server: background_records,
        });
    }
    fold_server_values(&mut raw_results)?;

    // Execution traces are appended by the launch observer inside application
    // processes, so they share the clone hazard of server evidence.
    let execution = TolerantJsonLines::<ExecutionTraceEvent>::all(
        entries
            .iter()
            .filter(|entry| entry.path.starts_with("execution.") && entry.path.ends_with(".jsonl"))
            .map(|entry| {
                TolerantJsonLines::read(&entry.contents, |line, events| {
                    serde_json::from_slice(line)
                        .map(|event| events.push(event))
                        .is_ok()
                })
            }),
    );
    let execution_events = execution.records;
    let count_event = |name: &str| {
        execution_events
            .iter()
            .filter(|event| event.kind() == name)
            .count()
    };
    let transport = TransportStats {
        processes: count_event("process"),
        child_launches: count_event("child-launch"),
        remote_launches: count_event("remote-launch"),
        workspace_capabilities: count_event("workspace-capability"),
        guest_processes: count_event("guest-process"),
        scoped_server_records,
        background_server_records,
        corrupt_records: scoped_corrupt_records
            + background_corrupt_records
            + execution.corrupt_records,
        corrupt_files: scoped_corrupt_files + background_corrupt_files + execution.corrupt_files,
    };
    let mut frontend = parse_entry::<FrontendRunDeclaration>(held("frontend.json"))?;
    let persisted = parse_entry::<PersistedCoverageModel>(held("coverage-model.json"))?;
    let coverage_model =
        persisted
            .into_declaration()
            .map_err(|reason| ReportError::InvalidJson {
                path: "coverage-model.json".into(),
                reason: reason.into(),
            })?;
    if frontend.language != coverage_model.language {
        return Err(ReportError::InvalidArchive(format!(
            "frontend language {} differs from coverage model language {}",
            frontend.language, coverage_model.language
        )));
    }
    resolve_probe_places(&mut raw_results, &manifest.probe_tables);
    separate_repeated_executions(&mut raw_results);
    release_leaked_phases(&mut raw_results);
    // After server work was credited to its tests by time, so a picked test
    // keeps what its requests did.
    if let Some(filter) = request
        .test_filter
        .as_ref()
        .filter(|filter| !filter.is_empty())
    {
        raw_results = filter.select(raw_results)?;
        // The runners the picked tests ran under: one whose tests were all
        // left out, background included, is not in this view.
        frontend.runners.retain(|declared| {
            raw_results
                .iter()
                .any(|raw| raw.provenance.runner == declared.runner)
        });
    }
    // Each mutant's verdict, from the tests the view keeps. A run measured
    // without its mutants has them listed beside its archive once
    // `supercov mutants` asked for them.
    let listed = entries
        .iter()
        .find(|entry| entry.path == "mutants.json")
        .map(parse_entry::<crate::js_mutant_links::MutantsFile>)
        .transpose()?;
    let listed = match listed {
        Some(listed) if listed.mutant_set.is_some() => Some(listed),
        archived => listed_beside(&request.archive_path)
            .filter(|beside| beside.mutant_set.is_some())
            .or(archived),
    };
    // A caller that keeps the list plans from it, and reads no weak
    // verdict: for a large merged run, working them out for every mutant
    // was seconds of its plan.
    let (kept, mutation) = if keep_listed {
        (listed, None)
    } else {
        (None, crate::js_weak_mutation::results(&raw_results, listed))
    };
    let normalized = CoverageReportRequest {
        run_id: request.run_id.clone(),
        manifest,
        raw_results,
        generated_at: request.generated_at.clone(),
        coverage_model: Some(coverage_model),
        integrity: request.integrity.clone(),
        test_exit_code: request.test_exit_code.clone(),
    };
    // Everything is parsed out of the archive's bytes -- 385 MB on a
    // 3,900-test run -- and nothing reads them again, so they need not stay
    // resident while the views are built beside what was parsed from them.
    drop(entries);
    crate::frontend_protocol::validate_frontend_report_request(&frontend, &normalized)
        .map_err(|error| ReportError::InvalidArchive(error.to_string()))?;
    Ok((frontend, normalized, transport, digest, mutation, kept))
}

fn probe_places(tables: &BTreeMap<String, ProbeTableIds>) -> ProbePlaces<'_> {
    ProbePlaces {
        tables: tables
            .iter()
            .map(|(key, table)| (key.as_str(), table))
            .collect(),
        followers: tables
            .iter()
            .filter(|(_, table)| !table.follows.is_empty())
            .map(|(key, table)| {
                let mut followers = rustc_hash::FxHashMap::<usize, Vec<&str>>::default();
                // Kept for its follows, so it has one at least.
                table.follows.iter().for_each(|[place, leader]| {
                    if let Some(id) = table.points.get(*place) {
                        followers.entry(*leader).or_default().push(id);
                    }
                });
                (key.as_str(), followers)
            })
            .collect(),
    }
}

/// Evidence that names a probe by its module's table and place -- a module
/// ships the table's key, not its ids -- named by the id at that place, so
/// nothing after this reads a place. A name of no table this run has is
/// left as it is: an id the manifest does not know, as a module from an
/// earlier run would have given.
fn resolve_probe_places(
    raw_results: &mut [RawTestResult],
    tables: &BTreeMap<String, ProbeTableIds>,
) {
    if tables.is_empty() {
        return;
    }
    let places = probe_places(tables);
    // Each result is its own, and the tables are only read: on every core,
    // a chunk of results at a time, the next chunk to whichever is free.
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(raw_results.len().max(1));
    let chunks = std::sync::Mutex::new(raw_results.chunks_mut(64));
    // One worker at least, as `threads` is.
    crate::threads::run_workers(threads, || {
        let mut probes = ResolvedProbes::default();
        loop {
            let Some(chunk) = chunks.lock().expect("no worker panics holding it").next() else {
                return;
            };
            chunk
                .iter_mut()
                .for_each(|raw| places.resolve(raw, &mut probes));
        }
    });
}

type ResolvedProbes = FastMap<std::sync::Arc<ServerProbe>, Vec<std::sync::Arc<ServerProbe>>>;

// Keyed by a table's 16-hex key and a place: a hasher made for short keys,
// as every hit, event and server record of a run is looked up here.
struct ProbePlaces<'a> {
    tables: rustc_hash::FxHashMap<&'a str, &'a ProbeTableIds>,
    /// For each table with dropped probes, the ids each leader place carries.
    followers: rustc_hash::FxHashMap<&'a str, rustc_hash::FxHashMap<usize, Vec<&'a str>>>,
}

impl<'a> ProbePlaces<'a> {
    /// Every place `raw` names, named by its id.
    fn resolve(&self, raw: &mut RawTestResult, probes: &mut ResolvedProbes) {
        let places = self;
        for snapshot in raw.runtime.iter_mut().chain(raw.browser.iter_mut()) {
            // A dropped probe's hit comes right after its leader's, where
            // the probe ran.
            snapshot.hits.edit(|kept| {
                let hits = std::mem::take(kept);
                kept.reserve(hits.len());
                for mut id in hits {
                    let followers = places.resolve_point(&mut id);
                    kept.push(id);
                    kept.extend(followers.iter().map(|follower| (*follower).to_owned()));
                }
            });
            for decision in &mut snapshot.decisions {
                places.decision(&mut decision.id);
            }
            let events = std::mem::take(&mut snapshot.events);
            snapshot.events.reserve(events.len());
            for mut event in events {
                let followers = match event.event_type.as_str() {
                    "hit" => places.resolve_point(&mut event.id),
                    "decision" => {
                        places.decision(&mut event.id);
                        &[]
                    }
                    _ => &[],
                };
                let leader = snapshot.events.len();
                snapshot.events.push(event);
                for follower in followers {
                    let event = &snapshot.events[leader];
                    snapshot.events.push(RuntimeEvent {
                        id: (*follower).to_owned(),
                        event_type: event.event_type.clone(),
                        vector: event.vector.clone(),
                        timestamp_ms: event.timestamp_ms,
                        phase_id: event.phase_id.clone(),
                        environment: event.environment.clone(),
                    });
                }
            }
            places.logicals(&mut snapshot.logicals);
        }
        let records = std::mem::take(&mut raw.server);
        raw.server.reserve(records.len());
        // A small attempt usually has the same probes as other tests,
        // allocated separately. Share by value across those tests. A large
        // attempt already shares allocations within its own table. Resolve
        // each once, keeping the input alive for the life of its key.
        let large = records.len() >= SERVER_BLOCK_SIZE;
        let mut local = FastMap::default();
        for record in records {
            let resolve = || {
                let mut probe = (*record.probe).clone();
                let mut followers = &[][..];
                if let Some(id) = probe.id.as_mut() {
                    match probe.record_type.as_str() {
                        "hit" => followers = places.resolve_point(id),
                        "decision" => places.decision(id),
                        _ => {}
                    }
                }
                std::iter::once(std::sync::Arc::new(probe))
                    .chain(followers.iter().map(|id| {
                        std::sync::Arc::new(ServerProbe {
                            id: Some((*id).to_owned()),
                            ..(*record.probe).clone()
                        })
                    }))
                    .collect::<Vec<_>>()
            };
            let probes = if large {
                &local
                    .entry(std::sync::Arc::as_ptr(&record.probe))
                    .or_insert_with(|| (record.probe.clone(), resolve()))
                    .1
            } else {
                probes.entry(record.probe.clone()).or_insert_with(resolve)
            };
            if let [probe] = probes.as_slice() {
                raw.server.push(ServerRecord {
                    probe: probe.clone(),
                    context: record.context,
                });
            } else {
                raw.server.extend(probes.iter().map(|probe| ServerRecord {
                    probe: probe.clone(),
                    context: record.context.clone(),
                }));
            }
        }
        raw.server.shrink_to_fit();
    }

    /// A point's id in place of the name `~p<key>.<place>` labels it by,
    /// with the ids whose probes were dropped beside it: the name read once
    /// for both, where each read it again.
    fn resolve_point(&self, name: &mut String) -> &[&'a str] {
        let Some((key, place)) = name
            .strip_prefix("~p")
            .and_then(|rest| rest.split_once('.'))
            .and_then(|(key, place)| Some((key, place.parse::<usize>().ok()?)))
        else {
            return &[];
        };
        let Some(table) = self.tables.get(key) else {
            return &[];
        };
        let followers = self
            .followers
            .get(key)
            .and_then(|followers| followers.get(&place))
            .map_or(&[][..], Vec::as_slice);
        if let Some(resolved) = table.points.get(place) {
            name.clone_from(resolved);
        }
        followers
    }

    /// The id `~<kind><key>.<place>` names, when it is one.
    fn id(&self, name: &str, kind: char) -> Option<&String> {
        let rest = name.strip_prefix('~')?.strip_prefix(kind)?;
        let (key, place) = rest.split_once('.')?;
        let place = place.parse::<usize>().ok()?;
        let table = self.tables.get(key)?;
        if kind == 'p' {
            table.points.get(place)
        } else {
            table.decisions.get(place)
        }
    }

    fn decision(&self, id: &mut String) {
        if let Some(resolved) = self.id(id, 'd') {
            id.clone_from(resolved);
        }
    }

    /// A module's selection outcomes are named by the point that was hit,
    /// and are the outcomes of its branch: the point's id up to its last
    /// `:`, as the runtime cut a branch from an id. A point of no branch had
    /// none recorded. Outcomes of one branch are one entry, each once, in
    /// the order first seen.
    fn logicals(&self, logicals: &mut Vec<LogicalSnapshot>) {
        if !logicals
            .iter()
            .any(|logical| self.id(&logical.id, 'p').is_some())
        {
            return;
        }
        let mut merged: Vec<LogicalSnapshot> = Vec::with_capacity(logicals.len());
        // A snapshot can cover thousands of branches. Index them by the
        // resolved branch name and keep the output in first-seen order.
        let mut positions = FastMap::<&str, usize>::default();
        positions.reserve(logicals.len());
        logicals.iter_mut().for_each(|logical| {
            let id = if let Some(resolved) = self.id(&logical.id, 'p') {
                let Some((branch, _)) = resolved
                    .rsplit_once(':')
                    .filter(|(branch, _)| !branch.is_empty())
                else {
                    return;
                };
                branch
            } else {
                &logical.id
            };
            match positions.get(id) {
                Some(&index) => {
                    let existing = &mut merged[index];
                    for vector in logical.vectors.drain(..) {
                        if !existing.vectors.contains(&vector) {
                            existing.vectors.push(vector);
                        }
                    }
                }
                None => {
                    positions.insert(id, merged.len());
                    merged.push(LogicalSnapshot {
                        id: id.to_owned(),
                        vectors: std::mem::take(&mut logical.vectors),
                    });
                }
            }
        });
        *logicals = merged;
    }
}

/// Rename or detach a phase once per burst. A context shared with a
/// different execution must keep its original phase there.
fn update_server_phases(records: &mut [ServerRecord], mut change: impl FnMut(&mut Option<String>)) {
    for group in records.chunk_by_mut(|a, b| std::sync::Arc::ptr_eq(&a.context, &b.context)) {
        let mut phase = group[0].context.phase_id.clone();
        change(&mut phase);
        if phase != group[0].context.phase_id {
            let context = std::sync::Arc::new(ServerContext {
                phase_id: phase,
                ..(*group[0].context).clone()
            });
            group
                .iter_mut()
                .for_each(|record| record.context = context.clone());
        }
    }
}

/// Give a test that ran again under the same identity phases of its own.
///
/// A runner's attempt counter lives in its process, so a command that runs the
/// same tests twice -- ms runs Jest once in Node's environment and once in the
/// edge runtime's -- mints the same attempt, and the same phase ids, twice.
/// Every such run was refused whole ("duplicate frontend phase ID"). A record
/// that declares a phase an earlier record already declared is another
/// execution: its phases, and its own references to them, are renamed apart.
/// Both executions stay one attempt, whose outcome folds as any attempt's does.
fn separate_repeated_executions(raw_results: &mut [RawTestResult]) {
    let mut declared = BTreeSet::<String>::new();
    let mut executions = BTreeMap::<String, usize>::new();
    for raw in raw_results.iter_mut() {
        let repeated = raw.phases.iter().any(|phase| declared.contains(&phase.id));
        if !repeated {
            declared.extend(raw.phases.iter().map(|phase| phase.id.clone()));
            continue;
        }
        let mut renamed = BTreeMap::<String, String>::new();
        // A record that repeats a phase has phases.
        raw.phases.iter().for_each(|phase| {
            let count = executions.entry(phase.id.clone()).or_insert(1);
            let fresh = loop {
                *count += 1;
                let candidate = format!("{}~{}", phase.id, count);
                if !declared.contains(&candidate) {
                    break candidate;
                }
            };
            renamed.insert(phase.id.clone(), fresh);
        });
        let rename = |phase: &mut Option<String>| {
            if let Some(fresh) = phase.as_ref().and_then(|id| renamed.get(id)) {
                *phase = Some(fresh.clone());
            }
        };
        raw.phases.iter_mut().for_each(|phase| {
            phase.id = renamed[&phase.id].clone();
            rename(&mut phase.caused_by_phase_id);
        });
        for snapshot in raw.runtime.iter_mut().chain(raw.browser.iter_mut()) {
            rename(&mut snapshot.phase_id);
            for event in &mut snapshot.events {
                rename(&mut event.phase_id);
            }
        }
        update_server_phases(&mut raw.server, rename);
        declared.extend(renamed.into_values());
    }
}

/// Untag evidence that names another test's phase.
///
/// Work a test starts can finish after it: axios's HTTP/2 upload tests leave a
/// stream settling, and 2.0.1's runtime tagged what it ran with the ended
/// test's assertion phase, inside the next test's record. Three such events
/// in 2,201 records made the whole run unreadable ("unknown frontend phase
/// reference"). A phase another record of the same run declares is not
/// corruption: the event keeps its hit in the record that holds it and loses
/// the phase it cannot belong to. A phase no record declares is still refused.
fn release_leaked_phases(raw_results: &mut [RawTestResult]) {
    let declared = raw_results
        .iter()
        .flat_map(|raw| raw.phases.iter().map(|phase| phase.id.clone()))
        .collect::<BTreeSet<_>>();
    // Each record is its own, and what the run declares is only read: on
    // every core, a chunk of records at a time, as `resolve_probe_places`
    // does. A merged run of shards that each measured the whole suite holds
    // every event of each.
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(raw_results.len().max(1));
    let chunks = std::sync::Mutex::new(raw_results.chunks_mut(64));
    // One worker at least, as `threads` is.
    crate::threads::run_workers(threads, || {
        loop {
            let Some(chunk) = chunks.lock().expect("no worker panics holding it").next() else {
                return;
            };
            chunk
                .iter_mut()
                .for_each(|raw| release_record_leaked_phases(raw, &declared));
        }
    });
}

/// `release_leaked_phases` of one record, given every phase the run
/// declares.
fn release_record_leaked_phases(raw: &mut RawTestResult, declared: &BTreeSet<String>) {
    let own = raw
        .phases
        .iter()
        .map(|phase| phase.id.clone())
        .collect::<BTreeSet<_>>();
    // Events come in runs of one phase: the last id's answer is kept.
    let mut last = None::<(String, bool)>;
    let mut leaked = |phase: &mut Option<String>| {
        let Some(id) = phase.as_ref() else { return };
        let leaks = match &last {
            Some((known, leaks)) if known == id => *leaks,
            _ => {
                let leaks = !own.contains(id) && declared.contains(id);
                last = Some((id.clone(), leaks));
                leaks
            }
        };
        if leaks {
            *phase = None;
        }
    };
    for snapshot in raw.runtime.iter_mut().chain(raw.browser.iter_mut()) {
        leaked(&mut snapshot.phase_id);
        for event in &mut snapshot.events {
            leaked(&mut event.phase_id);
        }
    }
    update_server_phases(&mut raw.server, leaked);
}

/// The analysis of a frontend run, from its request as an archive holds it:
/// what `analyze_coverage_archive` does once it has parsed the archive, and
/// what a run that still holds the request it archived calls instead of
/// reading the archive back.
pub fn analyze_frontend_request(
    frontend: &FrontendRunDeclaration,
    normalized: &CoverageReportRequest,
    transport: TransportStats,
) -> Result<CoverageReport, ReportError> {
    let mut report = crate::frontend_protocol::analyze_frontend_results(frontend, normalized)
        .map_err(|error| ReportError::InvalidArchive(error.to_string()))?;
    report.view.transport = Some(transport.clone());
    report.filters.passed.transport = Some(transport.clone());
    report.filters.failed.transport = Some(transport);
    Ok(report)
}

impl TransportStats {
    /// An archive with no launch-observer or server evidence: every frontend
    /// but JavaScript's.
    pub fn none() -> Self {
        Self {
            processes: 0,
            child_launches: 0,
            remote_launches: 0,
            workspace_capabilities: 0,
            guest_processes: 0,
            scoped_server_records: 0,
            background_server_records: 0,
            corrupt_records: 0,
            corrupt_files: 0,
        }
    }
}

#[cfg(test)]
mod tests {

    /// What the Playwright collector writes as columns (its own encoder made
    /// this one) reads as exactly the events it was made of, in their order:
    /// a phase or none, two environments, decisions with their vectors, and a
    /// timestamp earlier than the one before it.
    /// A snapshot's probe outcomes are kept, with columnar events or without,
    /// and a snapshot without any writes none.
    #[test]
    fn comparison_outcomes_survive_reading_and_writing() {
        let read: RuntimeSnapshot = serde_json::from_str(r#"{"hits":["a"],"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":["a"],"type":[0],"phase":[-1],"environment":[0],"t":[1]},"comparisons":[{"id":"src/a.ts:3:9","outcomes":["lt","eq"]},{"id":"src/a.ts:4:1-4:6#arith","outcomes":["differs"]}]}"#).unwrap();
        assert_eq!(read.comparisons.len(), 2);
        assert_eq!(read.comparisons[0].outcomes, ["lt", "eq"]);
        let written = serde_json::to_string(&read).unwrap();
        let again: RuntimeSnapshot = serde_json::from_str(&written).unwrap();
        assert_eq!(again.comparisons, read.comparisons);
        let plain = serde_json::to_string(&RuntimeSnapshot::default()).unwrap();
        assert!(!plain.contains("comparisons"), "{plain}");
    }

    /// A result as a report reads it. A run that ends checks it by the same
    /// rules: it refuses what this does, for the same reason, and knows of
    /// the others who ran them and whether they observed anything.
    fn read_result(record: &serde_json::Value) -> Result<RawTestResult, String> {
        let bytes = serde_json::to_vec(record).unwrap();
        let read = serde_json::from_slice::<RawTestResult>(&bytes).map_err(|e| e.to_string());
        let checked =
            serde_json::from_slice::<CheckedTestResult>(&bytes).map_err(|e| e.to_string());
        let known = |of: &RawTestResult| {
            let observed = !of.phases.is_empty()
                || !of.server.is_empty()
                || of.runtime.iter().chain(&of.browser).any(|snapshot| {
                    !snapshot.decisions.is_empty()
                        || !snapshot.hits.is_empty()
                        || !snapshot.events.is_empty()
                });
            (of.test_id.clone(), of.scope.clone(), of.retry, observed)
        };
        assert_eq!(
            checked.map(|it| {
                let observed = it.observed();
                (it.test_id, it.scope, it.retry, observed)
            }),
            read.as_ref().map(known).map_err(String::clone),
        );
        read
    }

    /// A test's process leaves its id to be worked out of what names it, and
    /// says once whose its record is.
    #[test]
    fn a_test_s_own_record_reads_as_one_with_its_id_and_scopes_written_out() {
        use serde_json::json;
        let id = "node:test:17f8744adf50ed407fe28617";
        let scope = json!({"version": 1, "runId": "run", "workerId": "node:test-1", "testId": id,
            "testKey": "key", "retry": 0, "attemptId": "key-0-token"});
        let log = json!({"modules": [], "probes": [{"type": "hit", "id": "src/a.js:3:1"}],
            "contexts": [{}], "marks": [[0, 0, 5]], "ids": [3]});
        let mut written = serde_json::to_value(raw("a", 0, "passed", &[])).unwrap();
        written["testId"] = json!(id);
        written["testFile"] = json!("tests/a.test.js");
        written["provenance"]["runner"] = json!("node:test");
        written["scope"] = scope.clone();
        written["server"] = json!({"scope": scope, "log": log});
        let mut own = written.clone();
        let without = |from: &mut serde_json::Value, field: &str| {
            assert!(from.as_object_mut().unwrap().remove(field).is_some());
        };
        without(&mut own, "testId");
        without(&mut own["scope"], "testId");
        without(&mut own["server"], "scope");
        own["registration"] = json!({"line": 3, "column": 1});
        let read = read_result(&own).unwrap();
        assert_eq!(read, read_result(&written).unwrap());
        assert_eq!(read.test_id.as_deref(), Some(id));
        assert_eq!(read.server.len(), 2);
        assert!(
            read.server
                .iter()
                .all(|record| { record.context.scope.as_deref() == read.scope.as_ref() })
        );
        without(&mut own, "registration");
        let nameless = read_result(&own).unwrap_err();
        assert!(
            nameless.starts_with("a scope of a test with no id"),
            "{nameless}"
        );
    }

    #[test]
    fn vitest_event_runs_restore_the_order_and_check_every_reference() {
        use serde_json::json;
        let snapshot = json!({
            "hits": ["a","b"],
            "eventRuns":{"phases":["p"], "data":[10,-1,2,0,-2,-3,0,3,-1,1,-2],
                "decisions":[["d",[23,32]]], "logicals":[["a",[0,1,2,3]]]}
        });
        let mut record = serde_json::to_value(raw("a", 0, "passed", &[])).unwrap();
        record["runtime"] = serde_json::json!([snapshot]);
        record["provenance"]["runner"] = serde_json::json!("vitest");
        let read = read_result(&record).unwrap();
        let events = &read.runtime[0].events;
        assert_eq!(
            events
                .iter()
                .map(|e| (e.id.as_str(), e.timestamp_ms, e.phase_id.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("a", 10, None),
                ("d", 10, None),
                ("d", 7, Some("p")),
                ("b", 7, Some("p")),
                ("d", 7, Some("p"))
            ]
        );
        assert_eq!(
            events[1].vector,
            Some(McdcVector {
                values: vec![Some(false), Some(true)],
                outcome: false
            })
        );
        assert_eq!(
            events[2].vector,
            Some(McdcVector {
                values: vec![Some(true), None],
                outcome: true
            })
        );
        assert_eq!(
            read.runtime[0].logicals[0]
                .vectors
                .iter()
                .map(|v| (v.right, v.truthy))
                .collect::<Vec<_>>(),
            [(false, false), (false, true), (true, false), (true, true)]
        );
        assert_eq!(events[1].vector, events[4].vector);
        assert_ne!(events[1].vector, events[2].vector);
        // A record of decisions alone observed something too.
        let mut only_decisions = record.clone();
        let snapshot = &mut only_decisions["runtime"][0];
        snapshot["hits"] = serde_json::json!([]);
        snapshot["eventRuns"]["data"] = serde_json::json!([10, -1, 1, -2]);
        let only_decisions = read_result(&only_decisions).unwrap();
        assert_eq!(only_decisions.runtime[0].events.len(), 1);
        // As did one in the form decisions had before their events.
        let mut older = record.clone();
        older["runtime"][0] = json!({
            "hits": [],
            "decisions": [{"id": "d", "vectors": [{"values": [true], "outcome": true}]}]
        });
        let older = read_result(&older).unwrap();
        assert_eq!(older.runtime[0].decisions[0].vectors.len(), 1);
        // So did one of which no event is left, or no vector; one with
        // nothing did not.
        for decisions in [
            record["runtime"][0]["eventRuns"]["decisions"].clone(),
            json!([["d", []]]),
            json!([]),
        ] {
            let mut eventless = record.clone();
            let snapshot = &mut eventless["runtime"][0];
            snapshot["hits"] = json!([]);
            snapshot["eventRuns"]["data"] = json!([]);
            snapshot["eventRuns"]["decisions"] = decisions;
            assert!(
                read_result(&eventless).unwrap().runtime[0]
                    .events
                    .is_empty()
            );
        }
        // A text that is none, and vectors that are no list of their numbers.
        for (place, value) in [
            ("/hits/0", json!(5)),
            ("/eventRuns/phases/0", json!(null)),
            ("/eventRuns/decisions/0/0", json!([])),
            ("/eventRuns/decisions/0/1", json!("23")),
            ("/eventRuns/decisions/0/1/0", json!(-1)),
            ("/eventRuns/logicals/0/1", json!({})),
            ("/eventRuns/logicals/0/1/0", json!(300)),
        ] {
            let mut invalid = record.clone();
            *invalid["runtime"][0].pointer_mut(place).unwrap() = value;
            assert!(read_result(&invalid).is_err(), "{place}");
        }
        for bad in [
            vec![1],
            vec![0, 0, 0],
            vec![0, 0, -1],
            vec![0, 0, 2, 0],
            vec![0, -2, 1, 1],
            vec![0, 1, 1, 1],
            vec![0, -1, 1, 2],
            vec![0, -1, 1, i64::MIN],
            vec![i64::MAX, -1, 1, 0, 1, 0, 1, 1],
        ] {
            let mut invalid = record.clone();
            invalid["runtime"][0]["eventRuns"]["data"] = serde_json::json!(bad);
            assert!(read_result(&invalid).is_err());
        }
        for (field, key) in [
            ("decisions", 0),
            ("decisions", 4),
            ("decisions", 2 * 3u64.pow(31)),
            ("logicals", 4),
        ] {
            let mut invalid = record.clone();
            invalid["runtime"][0]["eventRuns"][field][0][1][0] = serde_json::json!(key);
            assert!(read_result(&invalid).is_err());
        }
        for extra in [
            serde_json::json!({"decisions":[{"id":"d","vectors":[]}]}),
            serde_json::json!({"logicals":[{"id":"a","vectors":[]}]}),
            serde_json::json!({"events":[read.runtime[0].events[0]]}),
            serde_json::json!({"eventColumns":{"types":[],"phases":[],"environments":[],"id":[],"type":[],"phase":[],"environment":[],"t":[]}}),
        ] {
            let mut invalid = record.clone();
            invalid["runtime"][0]
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(read_result(&invalid).is_err());
        }
    }

    /// Mocha's, Vitest's and Jest's snapshot of a test is a log: it reads as
    /// the same snapshot with each of its events written out.
    #[test]
    fn a_snapshot_s_log_reads_as_its_events_written_out() {
        use serde_json::json;
        let vector = |values, outcome| json!({"values": values, "outcome": outcome});
        let [one, other] = [
            vector(json!([true, null]), true),
            vector(json!([false, true]), false),
        ];
        let comparisons = json!([{"id": "c", "outcomes": ["lt"]}]);
        let mut record = serde_json::to_value(raw("a", 0, "passed", &[])).unwrap();
        record["runtime"] = json!([{"comparisons": comparisons, "log": {
            "modules": [["m", 1, 3, 1, 2]],
            "probes": [
                {"type": "hit", "id": "a"},
                {"type": "decision", "id": "d", "vector": one},
                {"type": "decision", "id": "d", "vector": other},
                {"type": "logical", "id": "b", "outcome": "SF"},
                {"type": "logical", "id": "b", "outcome": "RT"},
            ],
            "contexts": [{}, {"phaseId": "p"}, {"phaseId": "q"}],
            "marks": [[0, 0, 1000], [4, 1, 5], [9, 2, 0]],
            "ids": [
                numbered_hit(1),
                described_probe(0),
                numbered_selection(2, 1),
                numbered_vector(1, 3 + 2, 1),
                described_probe(3),
                described_probe(1),
                numbered_hit(1),
                numbered_vector(1, 3 + 1, 0),
                described_probe(2),
                // All of it seen before, but the last two.
                numbered_vector(1, 3 + 2, 1),
                described_probe(1),
                described_probe(0),
                numbered_selection(2, 1),
                described_probe(3),
                numbered_selection(2, 2),
                described_probe(4),
            ]
        }}]);
        let event = |id: &str, vector: Option<&serde_json::Value>, at: i64, phase: Option<&str>| {
            json!({
                "type": if vector.is_some() { "decision" } else { "hit" },
                "id": id, "vector": vector, "timestampMs": at, "phaseId": phase,
                "environment": "server"
            })
        };
        let [yes, no] = [vector(json!([true]), true), vector(json!([false]), false)];
        let mut written_out = record.clone();
        written_out["runtime"] = json!([{
            "comparisons": comparisons,
            "hits": ["~pm.0", "a"],
            "decisions": [
                {"id": "~dm.0", "vectors": [yes, no]},
                {"id": "d", "vectors": [one, other]},
            ],
            "logicals": [
                {"id": "~pm.1", "vectors": [
                    {"right": false, "truthy": true}, {"right": true, "truthy": false}]},
                {"id": "b", "vectors": [
                    {"right": false, "truthy": false}, {"right": true, "truthy": true}]},
            ],
            "events": [
                event("~pm.0", None, 1000, None),
                event("a", None, 1000, None),
                event("~dm.0", Some(&yes), 1000, None),
                event("d", Some(&one), 1005, Some("p")),
                event("~pm.0", None, 1005, Some("p")),
                event("~dm.0", Some(&no), 1005, Some("p")),
                event("d", Some(&other), 1005, Some("p")),
                event("~dm.0", Some(&yes), 1005, Some("q")),
                event("d", Some(&one), 1005, Some("q")),
                event("a", None, 1005, Some("q")),
            ]
        }]);
        let read = read_result(&record).unwrap();
        assert_eq!(read, read_result(&written_out).unwrap());
        let mut as_written = record.clone();
        as_written["runtime"][0]["log"] = as_text(&record["runtime"][0]["log"]);
        assert_eq!(read, read_result(&as_written).unwrap());
        // Whether a test observed anything: `read_result` compares the two
        // readers' answers. Which way a selection went is no observation.
        for (ids, events) in [
            (vec![], 0),
            (vec![numbered_selection(2, 1)], 0),
            (vec![described_probe(3)], 0),
            (vec![numbered_selection(2, 1), numbered_hit(1)], 1),
            (vec![numbered_vector(1, 3 + 2, 1)], 1),
            (vec![described_probe(0)], 1),
            (vec![described_probe(3), described_probe(1)], 1),
        ] {
            let mut one = record.clone();
            let log = &mut one["runtime"][0]["log"];
            let marks = usize::from(!ids.is_empty());
            log["marks"] = json!(vec![(0, 0, 1000); marks]);
            log["ids"] = json!(ids);
            let read = read_result(&one).unwrap();
            assert_eq!(read.runtime[0].events.len(), events, "{ids:?}");
        }
        let refused = |change: &dyn Fn(&mut serde_json::Value), message: &str| {
            let mut changed = record.clone();
            change(&mut changed["runtime"][0]);
            let snapshot = changed["runtime"][0].clone();
            let said = read_result(&changed).unwrap_err();
            assert!(said.contains(message), "{said}: {snapshot}");
        };
        // Its events are in the log, or none of them is.
        for (field, value) in [
            ("hits", json!(["a"])),
            ("decisions", json!([{"id": "d", "vectors": []}])),
            ("logicals", json!([{"id": "b", "vectors": []}])),
            ("events", json!([event("a", None, 1, None)])),
            (
                "eventColumns",
                json!({"types":[],"phases":[],"environments":[],"id":[],"type":[],"phase":[],"environment":[],"t":[]}),
            ),
            (
                "eventRuns",
                json!({"phases":[],"data":[],"decisions":[],"logicals":[]}),
            ),
            ("phaseId", json!("p")),
        ] {
            refused(
                &|snapshot| snapshot[field] = value.clone(),
                "a snapshot mixing a log with other events",
            );
        }
        // What only a server's log has: a request, and a comparison's outcome.
        let nothing_of_a_server = "a snapshot's log holding what no snapshot does";
        refused(
            &|snapshot| snapshot["log"]["contexts"][0] = json!({"request": 1}),
            nothing_of_a_server,
        );
        for probe in [
            json!({"type": "comparison", "id": "a", "outcome": "lt"}),
            json!({"type": "hit"}),
            json!({"type": "hit", "id": "a", "vector": one}),
            json!({"type": "hit", "id": "a", "outcome": "RT"}),
            json!({"type": "decision", "id": "a"}),
            json!({"type": "decision", "id": "a", "vector": one, "outcome": "RT"}),
            json!({"type": "logical", "id": "a"}),
            json!({"type": "logical", "id": "a", "outcome": "lt"}),
            json!({"type": "logical", "id": "a", "outcome": "RT", "vector": one}),
        ] {
            refused(
                &|snapshot| snapshot["log"]["probes"][0] = probe.clone(),
                nothing_of_a_server,
            );
        }
        refused(
            &|snapshot| snapshot["log"]["ids"][0] = json!(numbered_hit(0)),
            "unknown log probe",
        );
        refused(
            &|snapshot| snapshot["log"]["marks"][0][1] = json!(3),
            "unknown log context",
        );
    }

    #[test]
    fn event_columns_are_read_in_order_and_each_is_checked() {
        let snapshot = serde_json::json!({
            "hits": ["a","b"],
            "eventColumns": {
                "types":["hit","decision"], "phases":["p"], "environments":["server"],
                "id":[0,"d",1], "type":[0,1,0], "phase":[-1,-1,0], "environment":[0,0,0],
                "t":[11,-2,3], "vector":{"1":{"values":[true,null],"outcome":true}}
            }
        });
        let mut record = serde_json::to_value(raw("a", 0, "passed", &[])).unwrap();
        record["runtime"] = serde_json::json!([snapshot]);
        record["browser"] = record["runtime"].clone();
        let read = read_result(&record).unwrap();
        assert_eq!(read.runtime, read.browser);
        assert_eq!(read.runtime[0].events.len(), 3);
        assert_eq!(read.runtime[0].events[2].timestamp_ms, 12);
        // Events alone observed something too.
        let mut events_only = record.clone();
        events_only["browser"] = serde_json::json!([]);
        events_only["runtime"][0]["hits"] = serde_json::json!([]);
        events_only["runtime"][0]["eventColumns"]["id"] = serde_json::json!(["a", "d", "b"]);
        assert_eq!(
            read_result(&events_only).unwrap().runtime[0].events,
            read.runtime[0].events
        );
        record["runtime"][0]["eventColumns"]["id"][0] = serde_json::json!(2);
        assert!(
            read_result(&record)
                .unwrap_err()
                .contains("an event naming a hit")
        );
    }

    #[test]
    fn columnar_events_read_as_the_events_they_were_made_of() {
        let written: RuntimeSnapshot = serde_json::from_str(r#"{"decisions":[],"hits":["a","b"],"logicals":[],"events":[{"type":"hit","id":"a","timestampMs":1793741378313,"phaseId":"p:1","environment":"browser"},{"type":"hit","id":"b","timestampMs":1793741378310,"environment":"browser"},{"type":"decision","id":"d","vector":{"values":[true,null,false],"outcome":true},"timestampMs":1793741378400,"phaseId":"p:2","environment":"browser"},{"type":"hit","id":"c","timestampMs":1793741378400,"phaseId":"p:1","environment":"server"},{"type":"decision","id":"d","vector":{"values":[false,null,false],"outcome":false},"timestampMs":1793741378401,"phaseId":null,"environment":"browser"}]}"#).unwrap();
        let columnar: RuntimeSnapshot = serde_json::from_str(r#"{"decisions":[],"hits":["a","b"],"logicals":[],"eventColumns":{"types":["hit","decision"],"phases":["p:1","p:2"],"environments":["browser","server"],"id":["a","b","d","c","d"],"type":[0,0,1,0,1],"phase":[0,-1,1,0,-1],"environment":[0,0,0,1,0],"t":[1793741378313,-3,90,0,1],"vector":{"2":{"values":[true,null,false],"outcome":true},"4":{"values":[false,null,false],"outcome":false}}}}"#).unwrap();
        assert_eq!(columnar, written);
        assert_eq!(columnar.events.len(), 5);
        // A hit named by its position in `hits` is that hit; any other id is
        // written out.
        let positions: RuntimeSnapshot = serde_json::from_str(r#"{"decisions":[],"hits":["a","b"],"logicals":[],"eventColumns":{"types":["hit","decision"],"phases":["p:1","p:2"],"environments":["browser","server"],"id":[0,1,"d","c","d"],"type":[0,0,1,0,1],"phase":[0,-1,1,0,-1],"environment":[0,0,0,1,0],"t":[1793741378313,-3,90,0,1],"vector":{"2":{"values":[true,null,false],"outcome":true},"4":{"values":[false,null,false],"outcome":false}}}}"#).unwrap();
        assert_eq!(positions, written);
        let past = r#"{"hits":["a"],"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":[1],"type":[0],"phase":[-1],"environment":[0],"t":[1]}}"#;
        assert!(serde_json::from_str::<RuntimeSnapshot>(past).is_err());
        let negative = r#"{"hits":["a"],"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":[-1],"type":[0],"phase":[-1],"environment":[0],"t":[1]}}"#;
        assert!(serde_json::from_str::<RuntimeSnapshot>(negative).is_err());
        let uneven = r#"{"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":["a","b"],"type":[0],"phase":[-1],"environment":[0],"t":[1]}}"#;
        assert!(serde_json::from_str::<RuntimeSnapshot>(uneven).is_err());
        let stray = r#"{"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":["a"],"type":[0],"phase":[-1],"environment":[0],"t":[1],"vector":{"3":{"values":[true],"outcome":true}}}}"#;
        assert!(serde_json::from_str::<RuntimeSnapshot>(stray).is_err());
        // Columns of no event are no events.
        let none: RuntimeSnapshot = serde_json::from_str(r#"{"eventColumns":{"types":[],"phases":[],"environments":[],"id":[],"type":[],"phase":[],"environment":[],"t":[]}}"#).unwrap();
        assert!(none.events.is_empty());
        // Each column indexes its table, and a timestamp is the sum of the
        // differences before it: an index past a table, a phase below -1,
        // or a sum past i64 is refused, by what it is.
        let one = |t: &str, kind: &str, phase: &str, environment: &str| {
            format!(
                r#"{{"eventColumns":{{"types":["hit"],"phases":["p"],"environments":["browser"],"id":["a"],"type":[{kind}],"phase":[{phase}],"environment":[{environment}],"t":[{t}]}}}}"#
            )
        };
        for (text, reason) in [
            (
                r#"{"eventColumns":{"types":["hit"],"phases":[],"environments":["browser"],"id":["a","b"],"type":[0,0],"phase":[-1,-1],"environment":[0,0],"t":[9223372036854775807,1]}}"#.to_owned(),
                "an event timestamp overflows",
            ),
            (one("1", "1", "-1", "0"), "an event type outside its table"),
            (one("1", "0", "1", "0"), "an event phase outside its table"),
            (one("1", "0", "-2", "0"), "an event phase outside its table"),
            (one("1", "0", "0", "1"), "an event environment outside its table"),
        ] {
            let error = serde_json::from_str::<RuntimeSnapshot>(&text)
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{error}");
        }
        assert_eq!(
            serde_json::from_str::<RuntimeSnapshot>(&one("1", "0", "0", "0"))
                .unwrap()
                .events[0]
                .phase_id
                .as_deref(),
            Some("p")
        );
    }
    /// No result passes or fails.
    #[test]
    fn no_result_passes_or_fails() {
        assert!(super::passing_coverage_results(&[]).is_empty());
        assert!(super::failed_coverage_results(&[]).is_empty());
        // And no evidence file holds no record.
        assert!(
            super::parse_json_lines::<serde_json::Value>(std::iter::empty())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_analysis_error_is_a_report_s() {
        let error = crate::coverage_analysis::AnalysisError::EmptyDecision { decision: 0 };
        assert!(matches!(ReportError::from(error), ReportError::Analysis(_)));
    }

    #[test]
    fn a_test_filter_picks_by_any_value_of_each_criterion_and_every_criterion_given() {
        let provenance = |tags: &[&str]| TestProvenance {
            runner: "playwright".into(),
            kind: "e2e".into(),
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            ..TestProvenance::default()
        };
        let api = provenance(&["api", "smoke"]);
        let filter = |tags: &[&str], titles: &[&str], files: &[&str]| TestFilter {
            tags: tags.iter().map(|value| value.to_string()).collect(),
            titles: titles.iter().map(|value| value.to_string()).collect(),
            files: files.iter().map(|value| value.to_string()).collect(),
            kind: None,
            runner: None,
        };
        let name = "checkout > pays by card @api";
        let file = Some("tests/e2e/checkout.spec.ts");
        assert!(filter(&["@API"], &[], &[]).matches(name, None, file, &api));
        assert!(filter(&["ui", "smoke"], &[], &[]).matches(name, None, file, &api));
        assert!(!filter(&["ui"], &[], &[]).matches(name, None, file, &api));
        assert!(filter(&[], &["PAYS BY"], &[]).matches(name, None, file, &api));
        // A positional name matches by its title.
        assert!(filter(&[], &["adds an item"], &[]).matches(
            "spec/cart_spec.rb[1:2]",
            Some("Cart adds an item"),
            None,
            &api
        ));
        assert!(filter(&[], &[], &["tests/e2e"]).matches(name, None, file, &api));
        assert!(filter(&[], &[], &["./tests/e2e/"]).matches(name, None, file, &api));
        assert!(filter(&[], &[], &["tests/e2e/checkout.spec.ts"]).matches(name, None, file, &api));
        // A directory is a whole segment, not a prefix of a name.
        assert!(!filter(&[], &[], &["tests/e"]).matches(name, None, file, &api));
        assert!(!filter(&["api"], &[], &["tests/unit"]).matches(name, None, file, &api));
        // A leading `!` excludes; with only exclusions, every other test.
        assert!(!filter(&["!api"], &[], &[]).matches(name, None, file, &api));
        assert!(filter(&["!ui", "!cron"], &[], &[]).matches(name, None, file, &api));
        assert!(!filter(&["smoke", "!API"], &[], &[]).matches(name, None, file, &api));
        assert!(filter(&[], &["!refund"], &["!tests/unit"]).matches(name, None, file, &api));
        assert!(!filter(&[], &[], &["!tests/e2e"]).matches(name, None, file, &api));
        let kinded = TestFilter {
            kind: Some("unit".into()),
            ..TestFilter::default()
        };
        assert!(!kinded.matches(name, None, file, &api));
        assert_eq!(
            filter(&["api"], &["pays"], &["tests"]).describe(),
            "--tag api --title pays --test-file tests"
        );
    }
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
        time::SystemTime,
    };

    use crate::evidence_archive::{EvidenceArchiveEntry, write_archive};

    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_view_holds_one_copy_of_each_id_it_names() {
        // What made analysis fit in memory: a view names each test at every
        // point, line and confidence it reached, and must share one copy of
        // the name rather than hold one per mention. A change that copies ids
        // again fails here before it shows up as gigabytes. The full and the
        // passing view are built side by side, each with its own copy.
        let root = std::env::temp_dir().join(format!(
            "supercov-shared-ids-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let directory = crate::run_store::create_analyzable_test_run(&root, "shared");
        let run = crate::run_store::discover_runs(&root)
            .unwrap()
            .runs
            .remove(0);
        let report = crate::run_store::analyze_stored_run(&run).unwrap();
        let _ = directory;
        for view in [&report.view, &report.filters.passed] {
            let mentions = view
                .points
                .iter()
                .flat_map(|point| point.tests.iter().chain(&point.confidence.tests))
                .chain(view.lines.iter().flat_map(|line| &line.tests))
                .collect::<Vec<_>>();
            assert!(
                mentions.len() >= 2,
                "the fixture names its test in several places"
            );
            let first = mentions[0];
            for mention in &mentions {
                assert_eq!(*mention, first);
                assert!(
                    mention.same_allocation(first),
                    "every mention shares one copy"
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn references_numbered_as_they_arrive_come_out_as_the_sets_inserted_directly() {
        // Out of order, repeated, interleaved across obligations, and sharing
        // long prefixes, as test and phase ids do.
        let arrivals = [
            ("py:statement:b", "h11/tests/test_x.py::test_b[2-50]"),
            ("py:statement:a", "h11/tests/test_x.py::test_b[2-50]"),
            ("py:statement:b", "h11/tests/test_x.py::test_a[1-50]"),
            ("py:statement:b", "h11/tests/test_x.py::test_b[2-50]"),
            ("py:statement:a", "h11/tests/test_x.py::test_b[10-50]"),
            ("py:statement:b", "h11/tests/test_x.py::test_a[1-50]"),
            ("py:statement:c", "python-phase:9"),
            ("py:statement:c", "python-phase:10"),
            ("py:statement:b", "h11/tests/test_x.py::test_b[2-50]"),
        ];
        let mut ids = Interner::default();
        let mut hits = HitIds::default();
        let mut numbered = References::default();
        // A hit known to another relation must not become covered here.
        hits.number("unused", &mut ids);
        let mut direct = HashMap::<String, BTreeSet<String>>::new();
        for (obligation, name) in arrivals {
            let hit = hits.number(obligation, &mut ids);
            let number = numbered.number(name, &mut ids);
            numbered.add_number(hit, number);
            direct
                .entry(obligation.to_owned())
                .or_default()
                .insert(name.to_owned());
        }
        let numbered = numbered
            .into_relation(true)
            .by_hit
            .into_iter()
            .enumerate()
            .filter(|(_, reached)| !reached.numbers.is_empty())
            .map(|(hit, reached)| {
                let obligation = hits.names[hit].to_string();
                let names = reached.names.iter().map(Id::to_string).collect::<Vec<_>>();
                let mut sorted_names = names.clone();
                sorted_names.sort();
                sorted_names.dedup();
                assert_eq!(
                    names, sorted_names,
                    "a relation lists its ids once, in order"
                );
                (obligation, names.into_iter().collect())
            })
            .collect::<HashMap<_, BTreeSet<String>>>();
        assert_eq!(numbered, direct);
        assert_eq!(
            hits.names_of(&Order::of(&hits.names).distinct(vec![3, 0, 1, 2, 1, 0])),
            [
                "py:statement:a",
                "py:statement:b",
                "py:statement:c",
                "unused"
            ]
            .map(Id::from)
        );
    }

    static ARCHIVE_ID: AtomicU64 = AtomicU64::new(0);

    fn point(id: &str, line: usize) -> PointMeta {
        PointMeta {
            id: id.into(),
            kind: PointKind::Statement,
            file: "src/app.js".into(),
            line,
            column: 0,
            source: "work();".into(),
            label: None,
        }
    }

    /// The tests that failed, as the view of the same records has them: by
    /// each test's last attempt, what was expected to fail turned round.
    #[test]
    fn failed_tests_are_those_of_the_view() {
        let named = |records: &[RawTestResult]| failed_tests(records.iter().map(|raw| raw.told()));
        assert_eq!(named(&[]), None);
        let mut setup = raw("a hook", 0, "failed", &[]);
        setup.role = "setup".into();
        assert_eq!(named(&[setup.clone()]), None, "no test was recorded");
        assert_eq!(named(&[raw("fine", 0, "passed", &[])]), Some(vec![]));

        let expected = |id: &str, status: &str| {
            let mut result = raw(id, 0, status, &[]);
            result.expected_status = Some("failed".into());
            result
        };
        let mut unstarted = raw("unstarted", 0, "unstarted", &[]);
        unstarted.retry = None;
        let mut said_flaky = raw("said to be flaky", 0, "passed", &[]);
        said_flaky.flaky = true;
        let records = [
            setup,
            raw("wrong", 0, "failed", &[]),
            raw("late", 0, "timedOut", &[]),
            raw("fine", 0, "passed", &[]),
            raw("skipped", 0, "skipped", &[]),
            // Passed when it ran again.
            raw("flaky", 0, "failed", &[]),
            raw("flaky", 1, "passed", &[]),
            raw("never", 0, "failed", &[]),
            raw("never", 1, "failed", &[]),
            // Two records of one attempt, the second of its coverage alone.
            raw("twice", 0, "failed", &[]),
            raw("twice", 0, "unknown", &[]),
            // The same test in two processes, of which one failed it.
            raw("in both", 0, "failed", &[]),
            raw("in both", 0, "passed", &[]),
            expected("fails as it should", "failed"),
            expected("passes against what it says", "passed"),
            unstarted,
            said_flaky,
        ];
        let named = named(&records).unwrap();
        assert_eq!(
            named,
            [
                "in both",
                "late",
                "never",
                "passes against what it says",
                "twice",
                "wrong"
            ]
        );
        let report = analyze_coverage_results(&CoverageReportRequest {
            run_id: "run".into(),
            manifest: CoverageManifest {
                metrics: None,
                unmeasured: Vec::new(),
                decisions: vec![],
                points: vec![],
                branches: vec![],
                limitations: vec![],
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            raw_results: records.to_vec(),
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(1)),
        })
        .unwrap();
        let of_the_view = report.view.tests.iter().filter(|test| test.role == "test");
        let of_the_view = of_the_view
            .filter(|test| matches!(test.outcome.as_str(), "failed" | "timedOut"))
            .map(|test| test.name.clone());
        assert_eq!(of_the_view.collect::<Vec<_>>(), named);
    }

    /// A test's time is the longest record of each attempt, its retries
    /// summed; a test no runner timed is listed untimed, and a result with
    /// no file is not a test the record names.
    #[test]
    fn test_times_sum_retries_and_list_untimed_tests() {
        let timed = |retry: usize, ms: u64| {
            let mut result = raw("timed", retry, "failed", &[]);
            result.duration_ms = Some(ms);
            result
        };
        let mut unfiled = raw("background", 0, "passed", &[]);
        unfiled.test_file = None;
        let times = test_times(&[
            timed(0, 4),
            timed(0, 6),
            timed(1, 5),
            raw("untimed", 0, "passed", &[]),
            unfiled,
        ]);
        let time = |name: &str, duration_ms| crate::source_manifest::TestTime {
            file: "tests/app.test.js".into(),
            name: name.into(),
            duration_ms,
        };
        assert_eq!(times, [time("timed", Some(11)), time("untimed", None)]);
    }

    fn raw(id: &str, retry: usize, status: &str, hits: &[&str]) -> RawTestResult {
        RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some(id.into()),
            scope: None,
            test: id.into(),
            test_file: Some("tests/app.test.js".into()),
            title: None,
            retry: Some(retry),
            status: Some(status.into()),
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
            phases: vec![],
            runtime: vec![RuntimeSnapshot {
                decisions: vec![],
                hits: hits.iter().map(|hit| String::from(*hit)).collect(),
                events: vec![],
                logicals: vec![],
                ..Default::default()
            }],
            browser: vec![],
            server: vec![],
        }
    }

    #[test]
    fn node_test_worker_selection_requires_unambiguous_background_evidence() {
        let timing = EvidenceArchiveEntry {
            path: "node-test-processes.jsonl".into(),
            contents: br#"{"worker":"node:test-123-token","file":"tests/app.test.js","durationMs":77,"background":"a-0.jsonl"}"#
                .to_vec(),
        };
        let writer = EvidenceArchiveEntry {
            path: "server/background/a-0.jsonl".into(),
            contents: vec![],
        };
        let mut attempt = raw("test", 0, "passed", &[]);
        attempt.scope = Some(ExecutionScope {
            version: 1,
            run_id: "r".into(),
            worker_id: "node:test-123-token".into(),
            test_id: "test".into(),
            test_key: "test".into(),
            retry: 0,
            attempt_id: "one".into(),
        });
        let hit: ServerRecord = serde_json::from_str(r#"{"type":"hit","id":"~pk.0"}"#).unwrap();
        // A worker can exit before it writes a test or its first hit.
        // Partial records must never suffice to narrow a plan.
        let mut incomplete = timing.clone();
        incomplete.contents = b"{".to_vec();
        let writer_map = BTreeMap::from([("a", vec![&writer])]);
        let timings = std::slice::from_ref(&timing);
        let attempts = std::slice::from_ref(&attempt);
        let hits = [vec![hit.clone()]];
        let mut workers = NodeTestProcesses::default();
        workers.read(&[], &[], &BTreeMap::new(), &[], &BTreeMap::new());
        assert!(workers.files_by_point.is_empty());
        workers.read(&[], attempts, &writer_map, &hits, &BTreeMap::new());
        workers.read(
            &[incomplete],
            attempts,
            &writer_map,
            &hits,
            &BTreeMap::new(),
        );
        assert!(workers.wall_ms.is_empty());
        assert!(workers.files_by_point.is_empty());
        workers.read(timings, &[], &writer_map, &hits, &BTreeMap::new());
        assert_eq!(workers.wall_ms["tests/app.test.js"], 77);
        assert!(workers.files_by_point.is_empty());
        workers.read(timings, attempts, &BTreeMap::new(), &[], &BTreeMap::new());
        assert!(workers.files_by_point.is_empty());
        workers.read(timings, attempts, &writer_map, &[vec![]], &BTreeMap::new());
        assert!(workers.files_by_point.is_empty());

        let check =
            |attempt: &RawTestResult, timings: usize, paths: usize, record: ServerRecord| {
                let mut workers = NodeTestProcesses::default();
                workers.read(
                    &vec![timing.clone(); timings],
                    std::slice::from_ref(attempt),
                    &BTreeMap::from([("a", vec![&writer; paths])]),
                    &[vec![hit.clone(), record]],
                    &BTreeMap::from([(
                        "k".into(),
                        ProbeTableIds {
                            points: vec!["leader".into(), "follower".into()],
                            follows: vec![[1, 0]],
                            decisions: vec![],
                        },
                    )]),
                );
                assert_eq!(workers.wall_ms["tests/app.test.js"], 77);
                workers.files_by_point
            };
        let valid = check(&attempt, 1, 1, hit.clone());
        assert_eq!(
            valid["leader"],
            BTreeSet::from(["tests/app.test.js".to_string()])
        );
        assert_eq!(valid["leader"], valid["follower"]);
        // A line of an older run's file named no worker: the file did.
        let older = EvidenceArchiveEntry {
            path: "node-test-process-123-token.jsonl".into(),
            contents: br#"{"file":"tests/app.test.js","durationMs":77,"background":"a-0.jsonl"}"#
                .to_vec(),
        };
        let mut workers = NodeTestProcesses::default();
        workers.read(&[older], attempts, &writer_map, &hits, &BTreeMap::new());
        assert_eq!(workers.files_by_point["~pk.0"], valid["leader"]);
        assert!(check(&attempt, 2, 1, hit.clone()).is_empty());
        assert!(check(&attempt, 1, 2, hit.clone()).is_empty());
        for context in [
            ServerContext {
                request: Some(1),
                ..(*hit.context).clone()
            },
            ServerContext {
                scope: attempt.scope.clone().map(Into::into),
                ..(*hit.context).clone()
            },
        ] {
            assert!(
                check(
                    &attempt,
                    1,
                    1,
                    ServerRecord {
                        context: context.into(),
                        ..hit.clone()
                    }
                )
                .is_empty()
            );
        }
        for kind in ["served", "hit"] {
            let mut invalid = hit.clone();
            let probe = std::sync::Arc::make_mut(&mut invalid.probe);
            probe.record_type = kind.into();
            probe.id = None;
            assert!(check(&attempt, 1, 1, invalid).is_empty());
        }
        attempt.role = "setup".into();
        assert!(check(&attempt, 1, 1, hit.clone()).is_empty());
        attempt.test_file = Some("tests/imported.test.js".into());
        assert!(check(&attempt, 1, 1, hit.clone()).is_empty());
        attempt.provenance.runner = "vitest".into();
        assert!(check(&attempt, 1, 1, hit.clone()).is_empty());
        attempt.scope = None;
        assert!(check(&attempt, 1, 1, hit.clone()).is_empty());
    }

    /// A server process names a selection's outcome by the place of the
    /// point it hit, as a snapshot does: once its records are a snapshot,
    /// the outcome is its branch's.
    #[test]
    fn a_server_s_logical_record_by_place_is_its_branch_s() {
        let tables = BTreeMap::from([(
            "k".to_owned(),
            ProbeTableIds {
                points: vec![
                    "pick:short".into(),
                    "pick:short".into(),
                    "pick:right".into(),
                    "pick:right".into(),
                ],
                decisions: Vec::new(),
                follows: Vec::new(),
            },
        )]);
        let record = |kind: &str, id: Option<&str>, outcome: Option<&str>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector: None,
                id: id.map(str::to_owned),
                outcome: outcome.map(str::to_owned),
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(1),
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        };
        let mut result = raw("a", 0, "passed", &[]);
        result.server = vec![
            record(SERVER_VALUES_RECORD, None, None),
            record("hit", Some("~pk.2"), None),
            record("logical", Some("~pk.2"), Some("RF")),
            record("logical", Some("~pk.1"), Some("ST")),
        ];
        let mut results = vec![result];
        fold_server_values(&mut results).unwrap();
        resolve_probe_places(&mut results, &tables);
        let values = results[0].runtime.last().unwrap();
        assert_eq!(
            values.logicals,
            [LogicalSnapshot {
                id: "pick".into(),
                vectors: vec![
                    LogicalVector {
                        right: false,
                        truthy: true
                    },
                    LogicalVector {
                        right: true,
                        truthy: false
                    },
                ],
            }]
        );
    }

    /// Evidence names a probe by its module's table and place; the report
    /// reads the id there, in every kind of record, and leaves a name of no
    /// table, or of a place beyond it, as an id it does not know.
    #[test]
    fn probe_places_are_read_back_through_their_tables() {
        let tables = BTreeMap::from([(
            "k".to_owned(),
            ProbeTableIds {
                points: vec![
                    "s1".into(),
                    "or:short".into(),
                    "or:short".into(),
                    "or:right".into(),
                    "plain".into(),
                ],
                decisions: vec!["d1".into()],
                follows: Vec::new(),
            },
        )]);
        let mut result = raw(
            "a",
            0,
            "passed",
            &["~pk.0", "~pk.1", "kept", "~pz.0", "~pk.9", "~dk.0"],
        );
        let vector = McdcVector {
            values: vec![Some(true)],
            outcome: true,
        };
        let snapshot = &mut result.runtime[0];
        snapshot.decisions = vec![DecisionSnapshot {
            id: "~dk.0".into(),
            vectors: vec![vector.clone()],
        }];
        let event = |event_type: &str, id: &str| RuntimeEvent {
            event_type: event_type.into(),
            id: id.into(),
            vector: (event_type == "decision").then(|| vector.clone()),
            timestamp_ms: 1,
            phase_id: None,
            environment: "browser".into(),
        };
        snapshot.events = vec![
            event("hit", "~pk.3"),
            event("decision", "~dk.0"),
            event("hit", "~dk.0"),
        ];
        let outcome = |right: bool, truthy: bool| LogicalVector { right, truthy };
        snapshot.logicals = vec![
            LogicalSnapshot {
                id: "~pk.1".into(),
                vectors: vec![outcome(false, true)],
            },
            LogicalSnapshot {
                id: "~pk.3".into(),
                vectors: vec![outcome(true, false), outcome(false, true)],
            },
            LogicalSnapshot {
                id: "~pk.4".into(),
                vectors: vec![outcome(true, true)],
            },
            LogicalSnapshot {
                id: "other".into(),
                vectors: vec![outcome(true, true)],
            },
        ];
        result.browser = result.runtime.clone();
        let record = |record_type: &str, id: &str| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: record_type.into(),
                vector: None,
                id: Some(id.into()),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(1),
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        };
        result.server = vec![
            record("hit", "~pk.0"),
            record("decision", "~dk.0"),
            record("served", "~pk.0"),
        ];
        let mut results = vec![result];
        resolve_probe_places(&mut results, &tables);
        let result = &results[0];
        for snapshot in result.runtime.iter().chain(&result.browser) {
            // A decision's name in a point's place is no point.
            assert_eq!(
                snapshot.hits,
                ["s1", "or:short", "kept", "~pz.0", "~pk.9", "~dk.0"]
            );
            assert_eq!(snapshot.decisions[0].id, "d1");
            assert_eq!(
                snapshot
                    .events
                    .iter()
                    .map(|event| event.id.as_str())
                    .collect::<Vec<_>>(),
                ["or:right", "d1", "~dk.0"]
            );
            // The two points of one branch are its one entry; a point of no
            // branch had none recorded.
            assert_eq!(
                snapshot.logicals,
                [
                    LogicalSnapshot {
                        id: "or".into(),
                        vectors: vec![outcome(false, true), outcome(true, false)]
                    },
                    LogicalSnapshot {
                        id: "other".into(),
                        vectors: vec![outcome(true, true)]
                    },
                ]
            );
        }
        assert_eq!(
            result
                .server
                .iter()
                .map(|record| record.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["s1", "d1", "~pk.0"]
        );
    }

    /// A name that does not read as a table's place, or names no table or a
    /// place beyond it, stays as written wherever it is: a decision, an event
    /// of any type, a server record with or without an id, and a module's
    /// selection outcomes, which merge into their branch's entry.
    #[test]
    fn names_no_table_holds_stay_as_written() {
        let tables = BTreeMap::from([(
            "k".to_owned(),
            ProbeTableIds {
                points: vec!["f".into(), "or:short".into(), "or:right".into()],
                decisions: vec!["d1".into()],
                // A place past the table follows nothing.
                follows: vec![[9, 0]],
            },
        )]);
        let mut result = raw("a", 0, "passed", &["~pk.x", "~pk.0"]);
        let names = ["plain", "~pk.0", "~dk", "~dk.x", "~dz.0", "~dk.5", "~dk.0"];
        let snapshot = &mut result.runtime[0];
        snapshot.decisions = names
            .iter()
            .map(|id| DecisionSnapshot {
                id: (*id).into(),
                vectors: Vec::new(),
            })
            .collect();
        snapshot.events = vec![RuntimeEvent {
            event_type: "assertion".into(),
            id: "~pk.0".into(),
            vector: None,
            timestamp_ms: 1,
            phase_id: None,
            environment: "browser".into(),
        }];
        let outcome = LogicalVector {
            right: false,
            truthy: true,
        };
        snapshot.logicals = vec![
            LogicalSnapshot {
                id: "~pk.1".into(),
                vectors: vec![outcome.clone()],
            },
            LogicalSnapshot {
                id: "~pk.2".into(),
                vectors: Vec::new(),
            },
        ];
        result.server = vec![ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: "hit".into(),
                vector: None,
                id: None,
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(1),
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        }];
        let mut results = vec![result];
        resolve_probe_places(&mut results, &tables);
        let snapshot = &results[0].runtime[0];
        assert_eq!(snapshot.hits, ["~pk.x", "f"]);
        assert_eq!(
            snapshot
                .decisions
                .iter()
                .map(|decision| decision.id.as_str())
                .collect::<Vec<_>>(),
            ["plain", "~pk.0", "~dk", "~dk.x", "~dz.0", "~dk.5", "d1"]
        );
        assert_eq!(snapshot.events[0].id, "~pk.0");
        assert_eq!(
            snapshot.logicals,
            [LogicalSnapshot {
                id: "or".into(),
                vectors: vec![outcome],
            }]
        );
        assert_eq!(results[0].server[0].id, None);
    }

    /// A probe dropped for the one before it is hit wherever that one is:
    /// in the hits, the events and the server's records, right after it, in
    /// its phase and at its time.
    #[test]
    fn a_dropped_probe_is_hit_with_its_leader() {
        let tables = BTreeMap::from([(
            "k".to_owned(),
            ProbeTableIds {
                points: vec!["f".into(), "s1".into(), "s2".into(), "s3".into()],
                decisions: Vec::new(),
                follows: vec![[1, 0], [2, 0]],
            },
        )]);
        let mut result = raw("a", 0, "passed", &["~pk.0", "~pk.3"]);
        let event = |id: &str, timestamp_ms: i64| RuntimeEvent {
            event_type: "hit".into(),
            id: id.into(),
            vector: None,
            timestamp_ms,
            phase_id: Some("p".into()),
            environment: "browser".into(),
        };
        result.runtime[0].events = vec![event("~pk.3", 1), event("~pk.0", 2)];
        result.server = vec![ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: "hit".into(),
                vector: None,
                id: Some("~pk.0".into()),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(3),
                phase_id: Some("p".into()),
                scope: None,
                request: Some(4),
            }
            .into(),
        }];
        let mut results = vec![result];
        resolve_probe_places(&mut results, &tables);
        let result = &results[0];
        assert_eq!(result.runtime[0].hits, ["f", "s1", "s2", "s3"]);
        assert_eq!(
            result.runtime[0].events,
            [
                event("s3", 1),
                event("f", 2),
                event("s1", 2),
                event("s2", 2)
            ]
        );
        assert_eq!(
            result
                .server
                .iter()
                .map(|record| (
                    record.id.as_deref().unwrap(),
                    record.context.timestamp_ms,
                    record.context.request
                ))
                .collect::<Vec<_>>(),
            [
                ("f", Some(3), Some(4)),
                ("s1", Some(3), Some(4)),
                ("s2", Some(3), Some(4))
            ]
        );
    }

    /// A filtered view keeps the tests it picks and the setup that ran in
    /// their files; setup in another file, and work outside every test, is
    /// no picked test's.
    #[test]
    fn a_filter_keeps_the_setup_of_the_files_it_picks_and_nothing_else() {
        let in_file = |id: &str, role: &str, file: &str| RawTestResult {
            duration_ms: None,
            span: None,
            role: role.into(),
            test_file: Some(file.into()),
            ..raw(id, 0, "passed", &[])
        };
        let results = vec![
            in_file("app", "test", "tests/app.test.js"),
            in_file("other", "test", "tests/other.test.js"),
            in_file("app setup", "setup", "tests/app.test.js"),
            in_file("other setup", "setup", "tests/other.test.js"),
            in_file("background", "background", "tests/app.test.js"),
        ];
        let filter = TestFilter {
            files: vec!["tests/app.test.js".into()],
            runner: Some("node:test".into()),
            ..TestFilter::default()
        };
        assert!(!filter.is_empty());
        let kept = filter.select(results.clone()).unwrap();
        assert_eq!(
            kept.iter().map(|raw| raw.test.as_str()).collect::<Vec<_>>(),
            ["app", "app setup"]
        );
        let jest = TestFilter {
            runner: Some("jest".into()),
            ..TestFilter::default()
        };
        assert!(matches!(
            jest.select(results),
            Err(ReportError::NoTestMatches(described)) if described == "--runner jest"
        ));
    }

    #[test]
    fn server_work_no_request_named_is_credited_to_the_only_test_running() {
        let phase = |start: i64, end: i64| CoveragePhase {
            id: format!("phase-{start}"),
            kind: "action".into(),
            operation: "get".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: start,
            ended_at_ms: Some(end),
            status: None,
            error: None,
        };
        let at = |timestamp: i64| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: "hit".into(),
                vector: None,
                id: Some(format!("hit-{timestamp}")),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(timestamp),
                phase_id: None,
                scope: None,
                request: Some(timestamp as u64),
            }
            .into(),
        };
        // Module loading in a test process: no request, never credited.
        let mut loading = at(170);
        std::sync::Arc::make_mut(&mut loading.context).request = None;
        let mut first = raw("checkout", 0, "passed", &[]);
        first.phases = vec![phase(100, 150), phase(160, 200)];
        let mut second = raw("refund", 0, "passed", &[]);
        second.phases = vec![phase(300, 400)];
        // A third that overlaps the second: they ran at once.
        let mut beside = raw("report", 0, "passed", &[]);
        beside.phases = vec![phase(350, 450)];
        // A test that reported no phase has no time to credit, though its
        // span says it was running.
        let mut unphased = raw("unphased", 0, "passed", &[]);
        unphased.span = Some([600, 700]);
        let mut results = vec![first, second, beside, unphased];
        // A second process repeats the work left after every test: it is
        // counted once.
        let left = credit_by_time(
            &mut results,
            vec![
                vec![at(50), at(155), loading, at(320), at(360), at(500), at(650)],
                vec![at(500)],
            ],
        );
        // During the first test, between two of its phases: its own.
        assert_eq!(results[0].server.len(), 1);
        assert_eq!(results[0].attribution, ATTRIBUTION_BY_TIME);
        // While the second ran alone: its own.
        assert_eq!(results[1].server.len(), 1);
        assert_eq!(results[1].attribution, ATTRIBUTION_BY_TIME);
        // Before any test, while two ran at once, and after all: no test's.
        assert_eq!(results[2].server.len(), 0);
        assert_eq!(results[2].attribution, ATTRIBUTION_EXACT);
        assert!(results[3].server.is_empty());
        // What is left says whether a test was running when its request
        // came: while two ran at once, one of them may have sent it.
        assert_eq!(
            left.iter()
                .map(|record| (record.context.timestamp_ms.unwrap(), record.context.request))
                .collect::<Vec<_>>(),
            [
                (50, Some(REQUEST_OUTSIDE_TESTS)),
                (170, None),
                (360, Some(REQUEST_DURING_TESTS)),
                (500, Some(REQUEST_OUTSIDE_TESTS)),
                (650, Some(REQUEST_DURING_TESTS)),
            ]
        );
        let left = left
            .iter()
            .filter_map(|record| record.context.timestamp_ms)
            .collect::<Vec<_>>();
        assert_eq!(left, [50, 170, 360, 500, 650]);
        // Still complete: the credit adds to the test's reach, never hides it.
        assert!(coverage_is_complete(ATTRIBUTION_BY_TIME));
        assert_eq!(
            least_exact(ATTRIBUTION_BY_TIME, ATTRIBUTION_PARTIAL),
            ATTRIBUTION_PARTIAL
        );
        assert_eq!(
            least_exact(ATTRIBUTION_EXACT, ATTRIBUTION_BY_TIME),
            ATTRIBUTION_BY_TIME
        );
    }

    #[test]
    fn with_a_server_per_worker_its_requests_are_credited_among_its_own_tests() {
        let scoped = |id: &str, start: i64, end: i64| {
            let mut result = raw(id, 0, "passed", &[]);
            result.scope = Some(ExecutionScope {
                version: 1,
                run_id: "run".into(),
                worker_id: format!("worker-{id}"),
                test_id: id.into(),
                test_key: id.into(),
                retry: 0,
                attempt_id: format!("attempt-{id}"),
            });
            result.phases = vec![CoveragePhase {
                id: format!("phase-{id}"),
                kind: "action".into(),
                operation: "get".into(),
                source: None,
                caused_by_phase_id: None,
                started_at_ms: start,
                ended_at_ms: Some(end),
                status: None,
                error: None,
            }];
            result
        };
        let record = |kind: &str, id: &str, at: i64, request: Option<u64>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector: None,
                id: Some(id.into()),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(at),
                phase_id: None,
                scope: None,
                request,
            }
            .into(),
        };
        // Two workers' tests overlap from 150 to 200; each has its own server.
        // A third test, from 400 to 500, sends only what names no test.
        let mut results = vec![
            scoped("first", 100, 200),
            scoped("second", 150, 300),
            scoped("curl", 400, 500),
        ];
        results[0].span = Some([100, 220]);
        let first_server = vec![
            record("served", "attempt-first", 101, None),
            // After its last phase and before teardown ended. This can
            // be its request, but cannot be credited to a phase.
            record("hit", "teardown", 215, Some(4)),
            // During the overlap: the first worker's server, so its test.
            record("hit", "webhook", 170, Some(1)),
            // While only the second worker's test runs: not this server's,
            // and not sent while a test of this server ran (a server a
            // harness starts for a later slot, checked while the earlier
            // slot's tests run).
            record("hit", "late", 250, Some(2)),
            // While the test no server was named by runs: it may have sent
            // it.
            record("hit", "curl", 450, Some(3)),
        ];
        let second_server = vec![record("served", "attempt-second", 151, None)];
        let left = credit_by_time(&mut results, vec![first_server, second_server]);
        assert_eq!(results[0].server.len(), 1, "{:?}", results[0].server);
        assert_eq!(results[0].server[0].id.as_deref(), Some("webhook"));
        assert!(results[1].server.is_empty());
        assert_eq!(
            left.iter()
                .map(|r| (r.id.clone().unwrap(), r.context.request))
                .collect::<Vec<_>>(),
            [
                ("teardown".to_owned(), Some(REQUEST_DURING_TESTS)),
                ("late".to_owned(), Some(REQUEST_OUTSIDE_TESTS)),
                ("curl".to_owned(), Some(REQUEST_DURING_TESTS)),
            ],
            "served markers are not coverage"
        );
    }

    /// A file noted as not measured at all leaves the totals whole -- its
    /// statements, decisions and branch outcomes -- its scope entry says why,
    /// listed or not, and its note blocks the run's measurement; the files
    /// beside it are as they were.
    #[test]
    fn a_file_noted_as_unmeasured_leaves_the_totals_and_says_why() {
        let point = |id: &str, file: &str| PointMeta {
            id: id.into(),
            kind: PointKind::Statement,
            file: file.into(),
            line: 2,
            column: 0,
            source: "work();".into(),
            label: None,
        };
        let note = |file: &str| {
            serde_json::json!({
                "id": format!("rust-worker-not-run#{file}"), "kind": "source-scope",
                "file": file, "line": 1, "column": 0, "source": "",
                "reason": "no test started it", "blocking": false, "wholeFile": true
            })
        };
        let manifest = |scope: Value| CoverageManifest {
            metrics: None,
            decisions: vec![DecisionMeta {
                id: "w-decision".into(),
                file: "w.rs".into(),
                line: 3,
                column: 1,
                source: "a && b".into(),
                conditions: vec!["a".into(), "b".into()],
                kind: "if".into(),
            }],
            points: vec![point("a-run", "a.rs"), point("w-run", "w.rs")],
            branches: vec![BranchMeta {
                id: "w-branch".into(),
                kind: "if".into(),
                file: "w.rs".into(),
                line: 3,
                column: 1,
                source: "if a".into(),
                alternatives: vec![BranchAlternativeMeta {
                    id: "w-branch:then".into(),
                    label: "then".into(),
                }],
            }],
            limitations: vec![
                note("w.rs"),
                serde_json::json!({
                    "id": "macro", "kind": "semantic-safety", "file": "w.rs", "line": 4,
                    "column": 0, "source": "m!()", "reason": "a macro", "blocking": false
                }),
                serde_json::json!({
                    "id": "beside", "kind": "semantic-safety", "file": "a.rs", "line": 4,
                    "column": 0, "source": "m!()", "reason": "a macro", "blocking": false
                }),
            ],
            unmeasured: Vec::new(),
            scope: Some(scope),
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        for scope in [
            serde_json::json!({"entries": [
                {"file": "a.rs", "status": "included", "reason": "source"},
                {"file": "w.rs", "status": "included", "reason": "source"}
            ]}),
            serde_json::json!({"entries": [{"file": "a.rs", "status": "included", "reason": "source"}]}),
        ] {
            let view =
                create_coverage_view(&manifest(scope), &[raw("test", 0, "passed", &[])], "time")
                    .unwrap();
            assert_eq!(view.summary.statements.total, 1);
            assert_eq!(view.summary.decisions, 0);
            assert_eq!(view.summary.branches.total, 0);
            assert!(view.summary.unmeasured_obligations.unwrap() >= 3);
            // Of the file's limitations only its note stays, and blocks: the
            // run's measurement is not complete. The file beside it keeps its
            // own.
            assert_eq!(view.limitations.len(), 2, "{:?}", view.limitations);
            assert_eq!(view.limitations[1]["id"], "beside");
            assert_eq!(view.limitations[0]["wholeFile"], true);
            assert!(blocking_limitation(&view.limitations[0]));
            assert!(!view.summary.coverage_complete);
            let entries = view.scope.unwrap()["entries"].clone();
            let entry = |file: &str| {
                entries
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["file"] == file)
                    .unwrap()
                    .clone()
            };
            assert_eq!(entry("a.rs")["status"], "included");
            assert_eq!(entry("w.rs")["status"], "excluded");
            assert_eq!(entry("w.rs")["reason"], "no test started it");
        }
        // A run with no scope still leaves the file's obligations out.
        let mut unscoped = manifest(serde_json::json!({}));
        unscoped.scope = None;
        let view =
            create_coverage_view(&unscoped, &[raw("test", 0, "passed", &[])], "time").unwrap();
        assert_eq!(view.summary.statements.total, 1);
        assert!(view.scope.is_none());
        // An empty scope lists the file all the same.
        let listed = whole_files_unmeasured(&manifest(serde_json::json!({"entries": []}))).unwrap();
        assert_eq!(listed.scope.unwrap()["entries"][0]["file"], "w.rs");
        // A note that does not say which file, or why, leaves every file in.
        let mut unnamed = manifest(serde_json::json!({"entries": []}));
        unnamed.limitations = vec![
            serde_json::json!({"wholeFile": true, "reason": "x"}),
            serde_json::json!({"wholeFile": true, "file": 1, "reason": "x"}),
            serde_json::json!({"wholeFile": true, "file": "w.rs"}),
            serde_json::json!({"wholeFile": true, "file": "w.rs", "reason": 1}),
        ];
        assert!(whole_files_unmeasured(&unnamed).is_none());
    }

    #[test]
    fn declined_obligations_are_unmeasured_never_uncovered() {
        // Two statements, neither executed. One of them Supercov declined to
        // measure. The declined one must not appear as a coverage gap: it
        // leaves the denominator and is reported as unmeasured instead.
        let point = |id: &str, line: usize| PointMeta {
            id: id.into(),
            kind: PointKind::Statement,
            file: "src/app.js".into(),
            line,
            column: 0,
            source: "work();".into(),
            label: None,
        };
        let measured_only = CoverageManifest {
            metrics: None,
            decisions: vec![],
            points: vec![point("measured", 1)],
            branches: vec![],
            limitations: vec![],
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let with_declined = CoverageManifest {
            metrics: None,
            decisions: vec![],
            points: vec![point("measured", 1), point("declined", 2)],
            branches: vec![],
            limitations: vec![],
            unmeasured: vec!["declined".into()],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };

        let baseline =
            create_coverage_view(&measured_only, &[raw("test", 0, "passed", &[])], "time").unwrap();
        let view =
            create_coverage_view(&with_declined, &[raw("test", 0, "passed", &[])], "time").unwrap();

        // The declined statement never inflates the uncovered count.
        assert_eq!(
            view.summary.statements.total, baseline.summary.statements.total,
            "a declined obligation stayed in the covered/uncovered denominator"
        );
        assert_eq!(view.summary.unmeasured_obligations, Some(1));
        assert_eq!(view.summary.exact_fraction_pct, Some(50.0));

        // Its line leaves the line total too, but not the report: the line is
        // still there to hang a limitation on, and it is neither covered nor
        // uncovered.
        assert_eq!(
            view.summary.lines.total, baseline.summary.lines.total,
            "a declined obligation kept its line in the line denominator"
        );
        let declined_line = view
            .lines
            .iter()
            .find(|line| line.line == 2)
            .expect("the declined line stays addressable");
        assert!(!declined_line.measured);
        assert!(!declined_line.covered);

        // A fully measured run keeps its previous output exactly: the new
        // fields are absent, not zero, so existing consumers see no change.
        assert_eq!(baseline.summary.unmeasured_obligations, None);
        assert_eq!(baseline.summary.exact_fraction_pct, None);
        let encoded = serde_json::to_string(&baseline.summary).unwrap();
        assert!(
            !encoded.contains("unmeasured") && !encoded.contains("exactFraction"),
            "a fully measured summary must serialize unchanged: {encoded}"
        );
    }

    #[test]
    fn a_declined_line_that_executed_is_neither_covered_nor_uncovered() {
        // The subtle case: the statement ran, but Supercov could not measure
        // it, so its line has no coverage question to answer. Counting it as
        // covered would inflate the ratio with a line nothing verified.
        let point = |id: &str| PointMeta {
            id: id.into(),
            kind: PointKind::Statement,
            file: "src/app.js".into(),
            line: 1,
            column: 0,
            source: "work();".into(),
            label: None,
        };
        let manifest = CoverageManifest {
            metrics: None,
            decisions: vec![],
            points: vec![point("declined")],
            branches: vec![],
            limitations: vec![],
            unmeasured: vec!["declined".into()],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let view = create_coverage_view(
            &manifest,
            &[raw("test", 0, "passed", &["declined"])],
            "time",
        )
        .unwrap();

        assert_eq!(view.summary.lines.total, 0);
        assert_eq!(view.summary.lines.covered, 0);
        let line = view.lines.first().expect("the line stays addressable");
        assert!(!line.measured);
        assert!(!line.covered, "an unmeasured line is not covered either");
    }

    #[test]
    fn report_retains_unexecuted_manifest_conditions() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![DecisionMeta {
                id: "decision".into(),
                file: "src/app.js".into(),
                line: 1,
                column: 0,
                source: "left && right".into(),
                conditions: vec!["left".into(), "right".into()],
                kind: "if".into(),
            }],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let view =
            create_coverage_view(&manifest, &[raw("test", 0, "passed", &[])], "time").unwrap();
        assert_eq!(view.summary.conditions, 2);
        assert_eq!(view.summary.covered_conditions, 0);
        assert_eq!(view.decisions[0].conditions.len(), 2);
    }

    /// A server's decision record names a decision by id, with a vector;
    /// one the manifest does not hold is passed over, as a hit of it is.
    #[test]
    fn a_server_decision_record_is_refused_for_each_way_it_breaks_the_manifest() {
        let meta = |id: &str, file: &str, source: &str| DecisionMeta {
            id: id.into(),
            file: file.into(),
            line: 1,
            column: 0,
            source: source.into(),
            conditions: vec!["left".into(), "right".into()],
            kind: "if".into(),
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![meta("decision", "src/app.js", "left && right")],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let vector = McdcVector {
            values: vec![Some(true), Some(true)],
            outcome: true,
        };
        let record = |id: Option<&str>, vector: Option<McdcVector>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: "decision".into(),
                vector,
                id: id.map(str::to_owned),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: None,
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        };
        let read = |record: ServerRecord| {
            let mut attempt = raw("test", 0, "passed", &[]);
            attempt.server.push(record);
            match create_coverage_view(&manifest, &[attempt], "time") {
                Ok(view) => format!(
                    "ok {}",
                    view.decisions
                        .iter()
                        .filter(|decision| decision.executed)
                        .count()
                ),
                Err(ReportError::InvalidServerRecord(reason)) => reason,
                Err(error) => format!("{error:?}"),
            }
        };
        assert_eq!(
            read(record(None, Some(vector.clone()))),
            "missing decision id"
        );
        assert_eq!(
            read(ServerRecord {
                probe: crate::coverage_report::ServerProbe {
                    record_type: "hit".into(),
                    vector: None,
                    id: None,
                    outcome: None,
                }
                .into(),
                ..record(None, None)
            }),
            "missing hit id"
        );
        assert_eq!(read(record(Some("decision"), None)), "missing vector");
        assert_eq!(read(record(Some("other"), Some(vector.clone()))), "ok 0");
        assert_eq!(read(record(Some("decision"), Some(vector))), "ok 1");
    }

    /// A branch whose every outcome a frontend declined is declined itself;
    /// one with an outcome left is still counted by that outcome.
    #[test]
    fn a_branch_with_every_outcome_declined_is_declined() {
        let branch = |id: &str, outcomes: &[&str]| BranchMeta {
            id: id.into(),
            kind: "if".into(),
            file: "src/app.js".into(),
            line: 1,
            column: 0,
            source: "x".into(),
            alternatives: outcomes
                .iter()
                .map(|outcome| BranchAlternativeMeta {
                    id: (*outcome).into(),
                    label: (*outcome).into(),
                })
                .collect(),
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: vec!["a1".into(), "a2".into(), "a3".into()],
            decisions: vec![],
            points: vec![],
            branches: vec![branch("b1", &["a1", "a2"]), branch("b2", &["a3", "a4"])],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let view =
            create_coverage_view(&manifest, &[raw("test", 0, "passed", &[])], "time").unwrap();
        assert_eq!(view.summary.branches.total, 1);
        assert_eq!(view.branches.len(), 1);
        assert_eq!(view.branches[0].meta.id, "b2");
        assert_eq!(view.branches[0].alternatives.len(), 1);
        assert_eq!(view.branches[0].alternatives[0].id, "a4");
    }

    #[test]
    fn frozen_manifest_ignores_out_of_scope_synthetic_decisions() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![DecisionMeta {
                id: "application-decision".into(),
                file: "src/app.js".into(),
                line: 1,
                column: 0,
                source: "left && right".into(),
                conditions: vec!["left".into(), "right".into()],
                kind: "if".into(),
            }],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let mut attempt = raw("test", 0, "passed", &[]);
        attempt.runtime[0].decisions.push(DecisionSnapshot {
            id: "synthetic-fixture".into(),
            vectors: vec![McdcVector {
                values: vec![Some(true), Some(true), Some(true)],
                outcome: true,
            }],
        });

        let view = create_coverage_view(&manifest, &[attempt], "time").unwrap();
        assert_eq!(view.decisions.len(), 1);
        assert_eq!(view.decisions[0].meta.id, "application-decision");
        assert!(view.decisions[0].vectors.is_empty());
    }

    #[test]
    fn frozen_manifest_refuses_a_vector_narrower_than_its_decision() {
        let expected = DecisionMeta {
            id: "application-decision".into(),
            file: "src/app.js".into(),
            line: 1,
            column: 0,
            source: "left && right".into(),
            conditions: vec!["left".into(), "right".into()],
            kind: "if".into(),
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![expected],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };

        // A vector of fewer conditions than its decision has is no reading
        // of it.
        let mut narrow = raw("test", 0, "passed", &[]);
        narrow.runtime[0].decisions.push(DecisionSnapshot {
            id: manifest.decisions[0].id.clone(),
            vectors: vec![McdcVector {
                values: vec![Some(true)],
                outcome: true,
            }],
        });
        assert!(matches!(
            create_coverage_view(&manifest, &[narrow], "time"),
            Err(ReportError::DecisionAnalysis { .. })
        ));
    }

    #[test]
    fn neither_timestamp_nor_explicit_phase_links_award_assertion_credit() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("hit", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let phase = CoveragePhase {
            id: "assertion".into(),
            kind: "assertion".into(),
            operation: "equal".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: 100,
            ended_at_ms: Some(120),
            status: Some("passed".into()),
            error: None,
        };
        let mut attempt = raw("test", 0, "passed", &["hit"]);
        attempt.phases.push(phase.clone());
        attempt.runtime[0].events.push(RuntimeEvent {
            event_type: "hit".into(),
            id: "hit".into(),
            vector: None,
            timestamp_ms: 110,
            phase_id: None,
            environment: "server".into(),
        });
        let inferred = create_coverage_view(&manifest, &[attempt.clone()], "time").unwrap();
        assert_eq!(inferred.points[0].confidence.level, "executed");

        attempt.runtime[0].events[0].phase_id = Some(phase.id);
        let explicit = create_coverage_view(&manifest, &[attempt], "time").unwrap();
        assert_eq!(explicit.points[0].confidence.level, "executed");
    }

    /// Each event counts for its phase as a browser's or a server's, named
    /// or placed by its time; one in no phase, or in a phase the test does
    /// not have, counts for none. A snapshot that names its phase counts each
    /// of its hits and vectors as that phase's. A decision without a vector
    /// and an event of no known type are refused.
    #[test]
    fn events_count_for_their_phase_by_environment_and_by_how_they_were_placed() {
        let decision = DecisionMeta {
            id: "d".into(),
            file: "src/app.js".into(),
            line: 1,
            column: 0,
            source: "left && right".into(),
            conditions: vec!["left".into(), "right".into()],
            kind: "if".into(),
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![decision.clone()],
            points: vec![point("hit", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let both = McdcVector {
            values: vec![Some(true), Some(true)],
            outcome: true,
        };
        let neither = McdcVector {
            values: vec![Some(false), Some(false)],
            outcome: false,
        };
        let phase = |id: &str, started_at_ms: i64| CoveragePhase {
            id: id.into(),
            kind: "action".into(),
            operation: id.into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms,
            ended_at_ms: Some(started_at_ms + 20),
            status: Some("passed".into()),
            error: None,
        };
        let event = |event_type: &str,
                     id: &str,
                     vector: Option<&McdcVector>,
                     timestamp_ms: i64,
                     phase_id: Option<&str>,
                     environment: &str| RuntimeEvent {
            event_type: event_type.into(),
            id: id.into(),
            vector: vector.cloned(),
            timestamp_ms,
            phase_id: phase_id.map(str::to_owned),
            environment: environment.into(),
        };
        let mut attempt = raw("test", 0, "passed", &["hit"]);
        attempt.phases = vec![phase("a", 100), phase("b", 200)];
        attempt.runtime[0].decisions.push(DecisionSnapshot {
            id: decision.id.clone(),
            vectors: vec![both.clone()],
        });
        attempt.runtime[0].events = vec![
            event("hit", "hit", None, 0, Some("a"), "browser"),
            event("hit", "hit", None, 210, None, "server"),
            event("decision", "d", Some(&both), 105, None, "browser"),
            event("decision", "d", Some(&neither), 0, Some("b"), "server"),
            event("hit", "hit", None, 0, Some("ghost"), "server"),
            event("hit", "hit", None, 50, None, "server"),
        ];
        attempt.browser.push(RuntimeSnapshot {
            decisions: vec![DecisionSnapshot {
                id: decision.id.clone(),
                vectors: vec![both.clone()],
            }],
            hits: vec!["hit".into()].into(),
            events: vec![],
            logicals: vec![],
            comparisons: Vec::new(),
            phase_id: Some("b".into()),
        });
        attempt.runtime.push(RuntimeSnapshot {
            decisions: vec![],
            hits: vec!["hit".into()].into(),
            events: vec![],
            logicals: vec![],
            comparisons: Vec::new(),
            phase_id: Some("ghost".into()),
        });
        // A stored run builds the index without retaining phase details.
        // Compare every byte, including the phase lines and vectors, the
        // per-runner attribution totals and every reverse lookup.
        use crate::coverage_index::{CoverageIndexError, CoverageViewId, sections_for_views};
        let views = [
            CoverageViewId::All,
            CoverageViewId::Passed,
            CoverageViewId::Failed,
        ];
        let mut request = CoverageReportRequest {
            run_id: "run".into(),
            manifest: manifest.clone(),
            raw_results: vec![attempt.clone(), raw("other", 0, "failed", &[])],
            coverage_model: None,
            integrity: None,
            generated_at: "time".into(),
            test_exit_code: ExitCodeInput::Missing,
        };
        for metrics in [None, Some(vec!["lines".into()])] {
            request.manifest.metrics = metrics;
            let build = |compact| {
                let built = views_with_phases(&request, &views, None, compact).unwrap();
                sections_for_views(built.map(|item| Ok::<_, CoverageIndexError>(item.unwrap())))
                    .unwrap()
            };
            assert_eq!(build(true), build(false));
        }
        request.raw_results.clear();
        assert!(matches!(
            coverage_views(&request, &views, None),
            Err(ReportError::NoEvidence(_))
        ));
        // The last declaration of a phase wins without moving its slot.
        let mut redeclared = attempt.clone();
        redeclared.phases.push(phase("a", 300));
        let replaced = create_coverage_view(&manifest, &[redeclared], "time").unwrap();
        assert_eq!(replaced.phases.len(), 2);
        let last = replaced
            .phases
            .iter()
            .find(|row| row.phase.id == "a")
            .unwrap();
        assert_eq!(last.phase.started_at_ms, 300);
        let view = create_coverage_view(&manifest, &[attempt.clone()], "time").unwrap();
        let counts = |id: &str| {
            let phase = view
                .phases
                .iter()
                .find(|phase| phase.phase.id == id)
                .unwrap();
            [
                phase.browser_events,
                phase.server_events,
                phase.explicit_events,
                phase.inferred_events,
                phase.explicit_browser_events,
                phase.inferred_browser_events,
                phase.explicit_server_events,
                phase.inferred_server_events,
            ]
        };
        assert_eq!(counts("a"), [2, 0, 1, 1, 1, 1, 0, 0]);
        assert_eq!(counts("b"), [2, 2, 3, 1, 2, 0, 1, 1]);

        let mut vectorless = attempt.clone();
        vectorless.runtime[0].events = vec![event("decision", "d", None, 0, Some("a"), "server")];
        assert!(matches!(
            create_coverage_view(&manifest, &[vectorless], "time"),
            Err(ReportError::InvalidEvent(id)) if id == "d"
        ));
        let mut unknown = attempt;
        unknown.runtime[0].events = vec![event("logical", "hit", None, 0, Some("a"), "server")];
        assert!(matches!(
            create_coverage_view(&manifest, &[unknown], "time"),
            Err(ReportError::InvalidEvent(kind)) if kind == "logical"
        ));
    }

    #[test]
    fn an_event_in_the_millisecond_one_phase_ended_and_the_next_began_is_the_first_ones() {
        let phase = |id: &str, started_at_ms: i64, ended_at_ms: i64| CoveragePhase {
            id: id.into(),
            kind: "action".into(),
            operation: id.into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms,
            ended_at_ms: Some(ended_at_ms),
            status: Some("passed".into()),
            error: None,
        };
        // `page.goto` resolved and the test's `expect` began in millisecond
        // 200. What the page ran while loading carried that time and no phase,
        // and all of it was the `expect`'s: the action that loaded the page
        // read as having run nothing.
        let handed_over = [phase("goto", 100, 200), phase("expect", 200, 214)];
        assert_eq!(phase_at(&handed_over.each_ref(), 199), Some("goto"));
        assert_eq!(phase_at(&handed_over.each_ref(), 200), Some("goto"));
        assert_eq!(phase_at(&handed_over.each_ref(), 201), Some("expect"));
        assert_eq!(phase_at(&handed_over.each_ref(), 99), None);
        // A phase that begins after a gap has its first millisecond to itself.
        let apart = [phase("goto", 100, 150), phase("click", 200, 214)];
        assert_eq!(phase_at(&apart.each_ref(), 200), Some("click"));
        // One inside another, still running, keeps what happens as it begins.
        let inside = [phase("step", 100, 300), phase("expect", 200, 220)];
        assert_eq!(phase_at(&inside.each_ref(), 200), Some("expect"));
        // Two that both lie within the millisecond: the later, as before.
        let instant = [phase("first", 200, 200), phase("second", 200, 210)];
        assert_eq!(phase_at(&instant.each_ref(), 200), Some("second"));
    }

    /// A run whose every result passed takes its passed view from the whole
    /// view rather than building it again, and it is what building it again
    /// gives: the passing results are all of them, in order.
    #[test]
    fn a_run_that_all_passed_has_the_whole_view_as_its_passed_view() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("a", 1), point("b", 2), point("unreached", 3)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let request = CoverageReportRequest {
            run_id: "run".into(),
            manifest,
            raw_results: vec![
                raw("first", 0, "passed", &["a"]),
                raw("second", 0, "passed", &["a", "b"]),
            ],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
        };
        let report = analyze_coverage_results(&request).unwrap();
        let passing = passing_coverage_results(&request.raw_results);
        assert_eq!(passing.len(), request.raw_results.len());
        let built = create_coverage_view_with_model(
            &request.manifest,
            &passing,
            &request.generated_at,
            &javascript_coverage_model(),
            &mut Interner::default(),
        )
        .unwrap();
        assert_eq!(report.filters.passed, built);
        assert_eq!(report.filters.passed, report.view);
        assert!(report.filters.failed.tests.is_empty());
    }

    /// A run whose results outside the passed view recorded nothing takes
    /// its passed view from the whole view without their tests, and it is
    /// what building it from the passing results gives: tests skipped beside
    /// passing ones in a file, a file whose tests were all skipped, and a kind
    /// and a runner only skipped tests had. A result outside it that recorded
    /// something, or whose test passed in another attempt, has it built.
    #[test]
    fn a_passed_view_without_silent_tests_is_the_one_built_from_passing_results() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("a", 1), point("b", 2), point("unreached", 3)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let silent = |id: &str, file: &str, kind: &str, runner: &str| {
            let mut result = raw(id, 0, "skipped", &[]);
            result.runtime.clear();
            result.test_file = Some(file.into());
            result.provenance.kind = kind.into();
            result.provenance.runner = runner.into();
            result
        };
        let mut other_runner = raw("other runner", 0, "passed", &["b"]);
        other_runner.provenance.runner = "vitest".into();
        let request = CoverageReportRequest {
            run_id: "run".into(),
            manifest,
            raw_results: vec![
                silent("skipped first", "tests/app.test.js", "unit", "node:test"),
                raw("first", 0, "passed", &["a"]),
                silent(
                    "skipped alone",
                    "tests/skipped.test.js",
                    "e2e",
                    "playwright",
                ),
                other_runner,
                raw("second", 0, "passed", &["a", "b"]),
                silent("skipped beside", "tests/app.test.js", "unit", "vitest"),
            ],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: Some(serde_json::json!({"fingerprint": "f"})),
            test_exit_code: ExitCodeInput::Missing,
        };
        let passing = passing_coverage_results(&request.raw_results);
        assert_eq!(passing.len(), 3);
        assert_eq!(
            silent_left_out(&request.raw_results, &passing),
            Some(BTreeSet::from([
                "skipped alone",
                "skipped beside",
                "skipped first"
            ]))
        );
        let report = analyze_coverage_results(&request).unwrap();
        let built =
            analyze_coverage_view(&request, crate::coverage_index::CoverageViewId::Passed).unwrap();
        assert_eq!(report.filters.passed, built);
        assert_ne!(report.filters.passed, report.view);
        assert_eq!(report.view.test_files.len(), 2);
        assert_eq!(report.filters.passed.test_files.len(), 1);
        assert_eq!(report.view.coverage_by_kind.len(), 2);
        assert_eq!(report.filters.passed.coverage_by_kind.len(), 1);

        // A result outside it that recorded something: built.
        let mut observed = request.clone();
        observed.raw_results[0].runtime = raw("x", 0, "skipped", &["unreached"]).runtime;
        let passing = passing_coverage_results(&observed.raw_results);
        assert_eq!(silent_left_out(&observed.raw_results, &passing), None);
        for recorded in [
            |result: &mut RawTestResult| {
                result.phases.push(CoveragePhase {
                    id: "p".into(),
                    kind: "test".into(),
                    operation: "p".into(),
                    source: None,
                    caused_by_phase_id: None,
                    started_at_ms: 1,
                    ended_at_ms: Some(2),
                    status: None,
                    error: None,
                })
            },
            |result: &mut RawTestResult| result.browser = raw("x", 0, "skipped", &[]).runtime,
            |result: &mut RawTestResult| {
                result.server.push(ServerRecord {
                    probe: crate::coverage_report::ServerProbe {
                        record_type: "hit".into(),
                        vector: None,
                        id: Some("a".into()),
                        outcome: None,
                    }
                    .into(),
                    context: crate::coverage_report::ServerContext {
                        timestamp_ms: None,
                        phase_id: None,
                        scope: None,
                        request: None,
                    }
                    .into(),
                })
            },
        ] {
            let mut recorded_request = request.clone();
            recorded(&mut recorded_request.raw_results[0]);
            let passing = passing_coverage_results(&recorded_request.raw_results);
            assert_eq!(
                silent_left_out(&recorded_request.raw_results, &passing),
                None
            );
        }
        let report = analyze_coverage_results(&observed).unwrap();
        assert_eq!(
            report.filters.passed,
            analyze_coverage_view(&observed, crate::coverage_index::CoverageViewId::Passed)
                .unwrap()
        );
        // A test skipped in one attempt that passed in another: built, its
        // attempts in the passed view being the passing one's alone.
        let mut retried = request.clone();
        retried
            .raw_results
            .push(raw("skipped first", 1, "passed", &["b"]));
        let passing = passing_coverage_results(&retried.raw_results);
        assert_eq!(silent_left_out(&retried.raw_results, &passing), None);
        let report = analyze_coverage_results(&retried).unwrap();
        assert_eq!(
            report.filters.passed,
            analyze_coverage_view(&retried, crate::coverage_index::CoverageViewId::Passed).unwrap()
        );
    }

    #[test]
    fn verified_view_uses_only_the_terminal_successful_attempt() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("failed", 1), point("passed", 2), point("expected", 3)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let failed = raw("flaky", 0, "failed", &["failed"]);
        let mut passed = raw("flaky", 1, "passed", &["passed"]);
        passed.flaky = true;
        let mut expected = raw("expected-failure", 0, "passed", &["expected"]);
        expected.expected_status = Some("failed".into());
        let request = CoverageReportRequest {
            run_id: "run".into(),
            manifest,
            raw_results: vec![failed, passed, expected],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
        };
        let report = analyze_coverage_results(&request).unwrap();
        // Each view built alone, as `minimize` builds the one it reads, is
        // the view built beside the others, integrity included or not.
        let mut with_integrity = request.clone();
        with_integrity.integrity = Some(serde_json::json!({"fingerprint": "f"}));
        let whole = analyze_coverage_results(&with_integrity).unwrap();
        for which in [
            crate::coverage_index::CoverageViewId::All,
            crate::coverage_index::CoverageViewId::Passed,
            crate::coverage_index::CoverageViewId::Failed,
        ] {
            assert_eq!(
                &analyze_coverage_view(&request, which).unwrap(),
                report.view_of(which)
            );
            assert_eq!(
                &analyze_coverage_view(&with_integrity, which).unwrap(),
                whole.view_of(which)
            );
        }
        // What fails the views fails the one view: no evidence, or an event
        // of no kind the analysis knows.
        let mut none = request.clone();
        none.raw_results.clear();
        assert!(matches!(
            analyze_coverage_view(&none, crate::coverage_index::CoverageViewId::All),
            Err(ReportError::NoEvidence(_))
        ));
        let mut unknown = request.clone();
        unknown.raw_results[0].phases = vec![CoveragePhase {
            id: "a".into(),
            kind: "action".into(),
            operation: "a".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: 0,
            ended_at_ms: Some(10),
            status: Some("passed".into()),
            error: None,
        }];
        unknown.raw_results[0].runtime[0].events = vec![RuntimeEvent {
            event_type: "logical".into(),
            id: "hit".into(),
            vector: None,
            timestamp_ms: 1,
            phase_id: Some("a".into()),
            environment: "server".into(),
        }];
        assert!(matches!(
            analyze_coverage_view(&unknown, crate::coverage_index::CoverageViewId::All),
            Err(ReportError::InvalidEvent(kind)) if kind == "logical"
        ));
        assert!(!report.filters.passed.points[0].covered);
        assert!(report.filters.passed.points[1].covered);
        assert!(!report.filters.passed.points[2].covered);
        assert!(report.filters.failed.points[0].covered);
        assert_eq!(
            report
                .view
                .tests
                .iter()
                .find(|test| test.name == "expected-failure")
                .unwrap()
                .outcome,
            "failed"
        );
        assert_eq!(report.view.tests[1].outcome, "flaky");
    }

    /// A request with no evidence, or evidence of another run, is refused
    /// before anything is analysed.
    #[test]
    fn a_request_without_its_own_evidence_is_refused() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("a", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let request = |raw_results: Vec<RawTestResult>| CoverageReportRequest {
            run_id: "run".into(),
            manifest: manifest.clone(),
            raw_results,
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
        };
        assert!(matches!(
            analyze_coverage_results(&request(Vec::new())),
            Err(ReportError::NoEvidence(run)) if run == "run"
        ));
        let mut foreign = raw("a", 0, "passed", &["a"]);
        foreign.scope = Some(ExecutionScope {
            version: 1,
            run_id: "other".into(),
            worker_id: "w".into(),
            test_id: "a".into(),
            test_key: "a".into(),
            retry: 0,
            attempt_id: "a:0".into(),
        });
        assert!(matches!(
            analyze_coverage_results(&request(vec![foreign])),
            Err(ReportError::ScopeMismatch { actual, .. }) if actual == "other"
        ));
        assert!(analyze_coverage_results(&request(vec![raw("a", 0, "passed", &["a"])])).is_ok());
        // A decision of no condition has nothing to analyse, and no view is
        // built of it.
        let empty = CoverageReportRequest {
            manifest: CoverageManifest {
                decisions: vec![DecisionMeta {
                    id: "d".into(),
                    file: "a".into(),
                    line: 1,
                    column: 1,
                    source: "x".into(),
                    conditions: Vec::new(),
                    kind: "if".into(),
                }],
                ..manifest.clone()
            },
            ..request(vec![raw("a", 0, "passed", &["a"])])
        };
        assert!(matches!(
            analyze_coverage_results(&empty),
            Err(ReportError::Analysis(_))
        ));
        assert!(
            coverage_views(&empty, &[crate::coverage_index::CoverageViewId::All], None)
                .unwrap()
                .all(|view| view.is_err())
        );
        // A coverage model named by no identifier is refused as one.
        let mut model = javascript_coverage_model();
        model.language = "Not An Identifier".into();
        let invalid = CoverageReportRequest {
            coverage_model: Some(model),
            ..request(vec![raw("a", 0, "passed", &["a"])])
        };
        assert!(matches!(
            analyze_coverage_results(&invalid),
            Err(ReportError::InvalidJson { path, .. }) if path == "coverage-model.json"
        ));
    }

    #[test]
    fn expected_failure_is_a_green_outcome_but_not_verified_or_failed_coverage() {
        let mut expected = raw("expected-failure", 0, "failed", &["expected"]);
        expected.expected_status = Some("failed".into());
        let companion = raw("expected-failure", 0, "failed", &["expected"]);
        let request = CoverageReportRequest {
            run_id: "run".into(),
            manifest: CoverageManifest {
                metrics: None,
                unmeasured: Vec::new(),
                decisions: vec![],
                points: vec![point("expected", 1)],
                branches: vec![],
                limitations: vec![],
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            raw_results: vec![companion, expected],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
        };
        let report = analyze_coverage_results(&request).unwrap();
        assert_eq!(report.view.tests[0].outcome, "passed");
        assert!(!report.filters.passed.points[0].covered);
        assert!(!report.filters.failed.points[0].covered);
    }

    #[test]
    fn selected_but_unstarted_test_is_not_an_invented_attempt() {
        let mut unstarted = raw("unstarted", 0, "unstarted", &[]);
        unstarted.scope = None;
        unstarted.retry = None;
        unstarted.runtime.clear();
        let request = CoverageReportRequest {
            run_id: "run".into(),
            manifest: CoverageManifest {
                metrics: None,
                unmeasured: Vec::new(),
                decisions: vec![],
                points: vec![],
                branches: vec![],
                limitations: vec![],
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            raw_results: vec![unstarted],
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Present(Some(100)),
        };
        let report = analyze_coverage_results(&request).unwrap();
        assert_eq!(report.view.tests[0].outcome, "unstarted");
        assert!(report.view.tests[0].attempts.is_empty());
        assert!(report.filters.passed.tests.is_empty());
        assert!(report.filters.failed.tests.is_empty());
    }

    fn archive(mut entries: Vec<EvidenceArchiveEntry>) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-report-{}-{nonce}-{}",
            std::process::id(),
            ARCHIVE_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("evidence.raw.gz");
        if !entries
            .iter()
            .any(|entry| entry.path == "coverage-model.json")
        {
            entries.push(EvidenceArchiveEntry {
                path: "coverage-model.json".into(),
                contents: serde_json::to_vec(
                    &PersistedCoverageModel::from_declaration(&javascript_coverage_model())
                        .unwrap(),
                )
                .unwrap(),
            });
        }
        if !entries.iter().any(|entry| entry.path == "frontend.json") {
            entries.push(EvidenceArchiveEntry {
                path: "frontend.json".into(),
                contents: serde_json::to_vec(&serde_json::json!({
                    "protocolVersion": 2,
                    "frontendId": "javascript",
                    "frontendVersion": "fixture-v1",
                    "language": "javascript",
                    "structuralSource": "owned-probes",
                    "runners": [{
                        "runner": "node:test",
                        "executionModel": "serial-in-process",
                        "attribution": {
                            "run": "exact",
                            "worker": "unavailable",
                            "test": "exact",
                            "retry": "exact",
                            "phase": "exact",
                            "action": "exact",
                            "assertion": "exact"
                        },
                        "limitations": [{
                            "id": "fixture-worker-unavailable",
                            "scopes": ["worker"],
                            "reason": "The fixture does not require worker identity"
                        }]
                    }],
                    "structuralLimitations": []
                }))
                .unwrap(),
            });
        }
        write_archive(entries, &path).unwrap();
        path
    }

    #[test]
    fn archive_analysis_rejects_any_malformed_recognized_jsonl() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("background-hit", 1), point("test-hit", 2)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        // Declare exactly the observed runners: the journal's node:test and the
        // synthesized background runner, shaped as the JavaScript run declares it.
        let unattributed = |axis: &str| {
            serde_json::json!({
                "id": format!("background-no-{axis}"),
                "scopes": [axis],
                "reason": format!("Runner background did not expose exact {axis} identity for every result")
            })
        };
        let frontend = serde_json::json!({
            "protocolVersion": 2,
            "frontendId": "javascript",
            "frontendVersion": "fixture-v1",
            "language": "javascript",
            "structuralSource": "owned-probes",
            "runners": [
                {
                    "runner": "node:test",
                    "executionModel": "serial-in-process",
                    "attribution": {
                        "run": "exact", "worker": "unavailable", "test": "exact", "retry": "exact",
                        "phase": "exact", "action": "exact", "assertion": "exact"
                    },
                    "limitations": [{
                        "id": "fixture-worker-unavailable",
                        "scopes": ["worker"],
                        "reason": "The fixture does not require worker identity"
                    }]
                },
                {
                    "runner": "background",
                    "executionModel": "parallel-unattributed",
                    "attribution": {
                        "run": "exact", "worker": "unavailable", "test": "unavailable", "retry": "unavailable",
                        "phase": "unavailable", "action": "unavailable", "assertion": "unavailable"
                    },
                    "limitations": [
                        unattributed("worker"), unattributed("test"), unattributed("retry"),
                        unattributed("phase"), unattributed("action"), unattributed("assertion")
                    ]
                }
            ],
            "structuralLimitations": []
        });
        let path = archive(vec![
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "frontend.json".into(),
                contents: serde_json::to_vec(&frontend).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "playwright-worker-1.mcdc.jsonl".into(),
                contents: {
                    let mut contents =
                        serde_json::to_vec(&raw("journal-test", 0, "passed", &["test-hit"]))
                            .unwrap();
                    contents.extend_from_slice(b"\npartial-final-line");
                    contents
                },
            },
            EvidenceArchiveEntry {
                path: "server/background/worker.jsonl".into(),
                contents: b"{\"type\":\"hit\",\"id\":\"background-hit\"}\nnot-json\n".to_vec(),
            },
        ]);
        let result = analyze_coverage_archive(&ArchiveReportRequest {
            archive_path: path.clone(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        });
        assert!(matches!(
            result,
            Err(ReportError::InvalidJson { path, .. })
                if path == "playwright-worker-1.mcdc.jsonl"
        ));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// An archive whose declaration or model cannot be read is refused,
    /// naming which.
    #[test]
    fn an_archive_whose_declaration_or_model_does_not_read_is_refused() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("known", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let manifest = EvidenceArchiveEntry {
            path: "manifest.json".into(),
            contents: serde_json::to_vec(&manifest).unwrap(),
        };
        let mut model = serde_json::to_value(
            PersistedCoverageModel::from_declaration(&javascript_coverage_model()).unwrap(),
        )
        .unwrap();
        model["schemaVersion"] = serde_json::json!(999);
        let analysed = |entries: Vec<EvidenceArchiveEntry>| {
            let path = archive(entries);
            let result = analyze_coverage_archive(&ArchiveReportRequest {
                archive_path: path.clone(),
                run_id: "run".into(),
                generated_at: "time".into(),
                integrity: None,
                test_exit_code: ExitCodeInput::Missing,
                test_filter: None,
            });
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
            result
        };
        for (entry, named) in [
            ("frontend.json", b"not json".to_vec()),
            ("coverage-model.json", b"not json".to_vec()),
            ("coverage-model.json", serde_json::to_vec(&model).unwrap()),
        ]
        .map(|(path, contents)| {
            (
                EvidenceArchiveEntry {
                    path: path.into(),
                    contents,
                },
                path,
            )
        }) {
            let result = analysed(vec![manifest.clone(), entry]);
            assert!(
                matches!(&result, Err(ReportError::InvalidJson { path, .. }) if path == named),
                "{named}: {result:?}"
            );
        }
    }

    #[test]
    fn a_torn_background_record_is_counted_not_fatal() {
        // Pool VMs restored from one snapshot are clones with the same pid and
        // cached shard path; their appends over a shared mount tear lines. One
        // torn line is one lost record: the report must still build, count it,
        // and surface it through the corrupt-evidence accounting.
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        // Declare exactly the observed runners: the journal's node:test and the
        // synthesized background runner, shaped as the JavaScript run declares it.
        let unattributed = |axis: &str| {
            serde_json::json!({
                "id": format!("background-no-{axis}"),
                "scopes": [axis],
                "reason": format!("Runner background did not expose exact {axis} identity for every result")
            })
        };
        let frontend = serde_json::json!({
            "protocolVersion": 2,
            "frontendId": "javascript",
            "frontendVersion": "fixture-v1",
            "language": "javascript",
            "structuralSource": "owned-probes",
            "runners": [
                {
                    "runner": "node:test",
                    "executionModel": "serial-in-process",
                    "attribution": {
                        "run": "exact", "worker": "unavailable", "test": "exact", "retry": "exact",
                        "phase": "exact", "action": "exact", "assertion": "exact"
                    },
                    "limitations": [{
                        "id": "fixture-worker-unavailable",
                        "scopes": ["worker"],
                        "reason": "The fixture does not require worker identity"
                    }]
                },
                {
                    "runner": "background",
                    "executionModel": "parallel-unattributed",
                    "attribution": {
                        "run": "exact", "worker": "unavailable", "test": "unavailable", "retry": "unavailable",
                        "phase": "unavailable", "action": "unavailable", "assertion": "unavailable"
                    },
                    "limitations": [
                        unattributed("worker"), unattributed("test"), unattributed("retry"),
                        unattributed("phase"), unattributed("action"), unattributed("assertion")
                    ]
                }
            ],
            "structuralLimitations": []
        });
        let path = archive(vec![
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "frontend.json".into(),
                contents: serde_json::to_vec(&frontend).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "playwright-worker-1.mcdc.jsonl".into(),
                contents: {
                    let mut contents =
                        serde_json::to_vec(&raw("journal-test", 0, "passed", &["test-hit"]))
                            .unwrap();
                    contents.push(b'\n');
                    contents
                },
            },
            EvidenceArchiveEntry {
                path: "execution.37360-1.168.jsonl".into(),
                contents: b"418836ceb3ac9b6277f\"}}\n".to_vec(),
            },
            EvidenceArchiveEntry {
                path: "server/background/process-5118-a1b2c3d4-0.jsonl".into(),
                contents: concat!(
                    // Two identical records travel separately. A values
                    // marker and a note of a served request are no work.
                    "{\"type\":\"values\"}\n",
                    "{\"type\":\"served\",\"id\":\"attempt\",\"timestampMs\":1}\n",
                    "{\"type\":\"hit\",\"id\":\"background-hit\"}\n",
                    "{\"type\":\"hit\",\"id\":\"background-hit\"}\n",
                    "{\"type\":\"decision\",\"meta\":{\"id\":\"torn\",\"file\":\"app/rou{\"type\":\"hit\",\"id\":\"other-clone\"}\n",
                    "{\"type\":\"hit\",\"id\":\"after-tear\"}\n",
                )
                .as_bytes()
                .to_vec(),
            },
            // A request served for a test whose result never arrived: its
            // scope joins no result, and it is set aside.
            EvidenceArchiveEntry {
                path: "server/orphan.jsonl".into(),
                contents: concat!(
                    "{\"type\":\"hit\",\"id\":\"orphan\",\"scope\":{\"version\":1,",
                    "\"runId\":\"run\",\"workerId\":\"w\",\"testId\":\"gone\",",
                    "\"testKey\":\"gone\",\"retry\":0,\"attemptId\":\"a\"}}\n",
                    // A request's torn record is counted, its file once.
                    "{\"type\":\"hit\",\"id\":\"tor\n",
                )
                .as_bytes()
                .to_vec(),
            },
            // Files beside the evidence that are not its records are not
            // read as records: these would be three more corrupt ones.
            EvidenceArchiveEntry {
                path: "server/notes.txt".into(),
                contents: b"not a record\n".to_vec(),
            },
            EvidenceArchiveEntry {
                path: "server/background/process-1.log".into(),
                contents: b"not a record\n".to_vec(),
            },
            EvidenceArchiveEntry {
                path: "execution.37360-1.txt".into(),
                contents: b"not a record\n".to_vec(),
            },
        ]);
        let report = analyze_coverage_archive(&ArchiveReportRequest {
            archive_path: path.clone(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        })
        .expect("a torn evidence line must not fail the whole run");
        let transport = report.view.transport.expect("transport stats");
        assert_eq!(transport.corrupt_records, 3);
        assert_eq!(transport.corrupt_files, 3);
        assert_eq!(transport.background_server_records, 3);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn archive_analysis_rejects_cross_run_evidence() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let mut result = raw("test", 0, "passed", &[]);
        result.scope = Some(ExecutionScope {
            version: 1,
            run_id: "other-run".into(),
            worker_id: "worker".into(),
            test_id: "test".into(),
            test_key: "key".into(),
            retry: 0,
            attempt_id: "attempt".into(),
        });
        let entries = vec![
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "worker/mcdc.json".into(),
                contents: serde_json::to_vec(&result).unwrap(),
            },
        ];
        let path = archive(entries);
        let request = ArchiveReportRequest {
            archive_path: path.clone(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        };
        assert!(matches!(
            analyze_coverage_archive(&request),
            Err(ReportError::InvalidArchive(reason))
                if reason.contains("expected=run actual=other-run")
        ));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn coverage_model_vectors_are_strict_and_language_binding_is_fatal() {
        let vectors: Value = serde_json::from_str(include_str!(
            "../test-assets/coverage-model-v1/vectors.json"
        ))
        .unwrap();
        for value in vectors["valid"].as_array().unwrap() {
            let model: PersistedCoverageModel = serde_json::from_value(value.clone()).unwrap();
            model.into_declaration().unwrap();
        }
        for vector in vectors["invalid"].as_array().unwrap() {
            let value = vector["value"].clone();
            if let Ok(model) = serde_json::from_value::<PersistedCoverageModel>(value) {
                assert!(
                    model.into_declaration().is_err(),
                    "accepted invalid model vector: {}",
                    vector["reason"]
                );
            }
        }

        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let path = archive(vec![
            EvidenceArchiveEntry {
                path: "coverage-model.json".into(),
                contents: serde_json::to_vec(&PersistedCoverageModel {
                    schema_version: COVERAGE_MODEL_SCHEMA_VERSION,
                    language: "rust".into(),
                    variant: "rust-source-v1".into(),
                    name: "Rust source coverage".into(),
                    completeness_meaning: "Every Rust obligation was satisfied.".into(),
                    measured: vec!["Rust statements".into()],
                    not_measured: vec![],
                })
                .unwrap(),
            },
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest).unwrap(),
            },
        ]);
        assert!(matches!(
            analyze_coverage_archive(&ArchiveReportRequest {
                archive_path: path.clone(),
                run_id: "run".into(),
                generated_at: "time".into(),
                integrity: None,
                test_exit_code: ExitCodeInput::Missing,
                test_filter: None,
            }),
            Err(ReportError::InvalidArchive(reason))
                if reason.contains("javascript differs from coverage model language rust")
        ));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn explicit_null_exit_code_remains_distinct_from_an_absent_exit_code() {
        let request: CoverageReportRequest = serde_json::from_value(serde_json::json!({
            "runId": "run",
            "manifest": { "decisions": [], "points": [], "branches": [] },
            "rawResults": [{
                "test": "test",
                "status": "passed",
                "browser": [],
                "server": []
            }],
            "generatedAt": "time",
            "testExitCode": null
        }))
        .unwrap();
        let report = analyze_coverage_results(&request).unwrap();
        assert_eq!(
            report.execution,
            Some(ExecutionResult {
                test_exit_code: None,
                valid: false,
            })
        );
    }
    #[test]
    fn scoped_node_probes_keep_their_phase_and_unscoped_server_work_uses_the_clock() {
        let request: CoverageReportRequest = serde_json::from_value(serde_json::json!({
            "runId": "run",
            "manifest": { "decisions": [], "points": [], "branches": [] },
            "rawResults": [{
                "test": "test", "status": "passed",
                "provenance": {"runner":"node:test", "source":"runner-default", "kind":"unit"},
                "phases": [{
                    "id": "p", "kind": "assertion",
                    "operation": "assert.ok", "startedAtMs": 5, "endedAtMs": 6
                }],
                "browser": [],
                "server": [
                    { "type": "hit", "id": "before", "timestampMs": 5,
                      "scope": { "version": 1, "runId": "run", "workerId": "node:test-1",
                                 "testId": "test", "testKey": "key", "retry": 0, "attemptId": "a" } },
                    { "type": "hit", "id": "inside", "timestampMs": 5, "phaseId": "p" },
                    { "type": "hit", "id": "request", "timestampMs": 5, "request": 1 }
                ]
            }],
            "generatedAt": "time",
            "testExitCode": 0
        }))
        .unwrap();
        let report = analyze_coverage_results(&request).unwrap();
        let phase = &report.view.phases[0];
        assert_eq!(phase.explicit_server_events, 1);
        assert_eq!(phase.inferred_server_events, 1);
        assert_eq!(phase.server_events, 2);
        let mut repeated = request.clone();
        let original = &mut repeated.raw_results[0];
        original.retry = Some(0);
        let mut again = original.clone();
        again.phases.clear();
        let mut retry = again.clone();
        retry.retry = Some(1);
        repeated.raw_results.extend([retry, again]);
        // Direct view requests can also redeclare a phase. The later
        // declaration replaces its earlier state.
        let mut same_phase = request.clone();
        same_phase.raw_results.push(request.raw_results[0].clone());
        let declared_twice = analyze_coverage_results(&same_phase).unwrap();
        assert_eq!(declared_twice.view.phases, report.view.phases);
        let before = analyze_coverage_results(&repeated).unwrap();
        prepare_for_index(&mut repeated.raw_results);
        assert_eq!(repeated.raw_results[1].server.len(), 3);
        assert_eq!(repeated.raw_results[2].server.len(), 2);
        let after = analyze_coverage_results(&repeated).unwrap();
        assert_eq!(before.view, after.view);
        assert_eq!(before.filters, after.filters);
    }

    /// A server record naming a phase its test does not have counts for no
    /// phase, as one stamped before every phase does not.
    #[test]
    fn a_server_record_of_no_phase_of_its_test_counts_for_none() {
        let request: CoverageReportRequest = serde_json::from_value(serde_json::json!({
            "runId": "run",
            "manifest": { "decisions": [], "points": [], "branches": [] },
            "rawResults": [{
                "test": "test",
                "status": "passed",
                "phases": [{
                    "id": "t-0:assertion:1", "kind": "assertion",
                    "operation": "assert.ok", "startedAtMs": 5
                }],
                "browser": [],
                "server": [
                    { "type": "hit", "id": "elsewhere", "timestampMs": 6, "phaseId": "z-0:assertion:9" },
                    { "type": "hit", "id": "early", "timestampMs": 1 }
                ]
            }],
            "generatedAt": "time",
            "testExitCode": 0
        }))
        .unwrap();
        let report = analyze_coverage_results(&request).unwrap();
        let phases = &report.view.phases;
        assert_eq!(phases.len(), 1);
        assert_eq!(phases[0].server_events, 0, "{phases:?}");
    }

    #[test]
    fn a_phase_leaked_from_another_test_is_untagged_and_an_unknown_one_is_kept() {
        let record = |test: &str, phases: &[&str], events: &[(&str, &str)]| -> RawTestResult {
            serde_json::from_value(serde_json::json!({
                "test": test,
                "phases": phases.iter().map(|id| serde_json::json!({
                    "id": id, "kind": "assertion", "operation": "assert.ok", "startedAtMs": 0
                })).collect::<Vec<_>>(),
                "runtime": [{
                    "events": events.iter().map(|(id, phase)| serde_json::json!({
                        "type": "hit", "id": id, "timestampMs": 0, "phaseId": phase, "environment": "server"
                    })).collect::<Vec<_>>()
                }]
            }))
            .unwrap()
        };
        let mut results = vec![
            record(
                "upload",
                &["a-0:assertion:1"],
                &[("own", "a-0:assertion:1")],
            ),
            // The stream the upload left settling ran during the next test.
            record(
                "form data",
                &["b-0:assertion:1"],
                &[
                    ("late", "a-0:assertion:1"),
                    ("mine", "b-0:assertion:1"),
                    ("corrupt", "z-0:assertion:9"),
                ],
            ),
        ];
        release_leaked_phases(&mut results);
        let phases = |raw: &RawTestResult| {
            raw.runtime[0]
                .events
                .iter()
                .map(|event| (event.id.clone(), event.phase_id.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            phases(&results[0]),
            [("own".into(), Some("a-0:assertion:1".into()))]
        );
        assert_eq!(
            phases(&results[1]),
            [
                ("late".into(), None),
                ("mine".into(), Some("b-0:assertion:1".into())),
                // No record declares it: that is corruption, and it is refused later.
                ("corrupt".into(), Some("z-0:assertion:9".into())),
            ]
        );
    }

    #[test]
    fn a_test_run_twice_under_one_identity_keeps_both_executions_apart() {
        // ms runs its Jest suite twice, in Node's environment and the edge
        // runtime's; each process numbers the same test's attempt 0.
        let record = |status: &str, events: &[(&str, &str)]| -> RawTestResult {
            serde_json::from_value(serde_json::json!({
                "test": "parse",
                "testId": "parse",
                "retry": 0,
                "status": status,
                "phases": [
                    { "id": "t-0:assertion:1", "kind": "assertion", "operation": "expect", "startedAtMs": 0 },
                    { "id": "t-0:assertion:2", "kind": "assertion", "operation": "expect", "startedAtMs": 0, "causedByPhaseId": "t-0:assertion:1" }
                ],
                "runtime": [{
                    "events": events.iter().map(|(id, phase)| serde_json::json!({
                        "type": "hit", "id": id, "timestampMs": 0, "phaseId": phase, "environment": "server"
                    })).collect::<Vec<_>>()
                }],
                "server": events.iter().map(|(id, phase)| serde_json::json!({
                    "type": "hit", "id": format!("server-{id}"), "phaseId": phase
                })).collect::<Vec<_>>()
            }))
            .unwrap()
        };
        let mut results = vec![
            record("failed", &[("node", "t-0:assertion:1")]),
            record("passed", &[("edge", "t-0:assertion:2")]),
            record("passed", &[("third", "t-0:assertion:1")]),
        ];
        separate_repeated_executions(&mut results);
        // A server record of each execution follows its phase's new name.
        for raw in &results {
            assert_eq!(
                raw.server[0].context.phase_id, raw.runtime[0].events[0].phase_id,
                "{raw:?}"
            );
        }
        let ids = |raw: &RawTestResult| {
            raw.phases
                .iter()
                .map(|phase| (phase.id.clone(), phase.caused_by_phase_id.clone()))
                .collect::<Vec<_>>()
        };
        let events = |raw: &RawTestResult| {
            raw.runtime[0]
                .events
                .iter()
                .map(|event| event.phase_id.clone().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(&results[0]),
            [
                ("t-0:assertion:1".into(), None),
                ("t-0:assertion:2".into(), Some("t-0:assertion:1".into()))
            ]
        );
        assert_eq!(
            ids(&results[1]),
            [
                ("t-0:assertion:1~2".into(), None),
                ("t-0:assertion:2~2".into(), Some("t-0:assertion:1~2".into()))
            ]
        );
        assert_eq!(events(&results[1]), ["t-0:assertion:2~2"]);
        assert_eq!(events(&results[2]), ["t-0:assertion:1~3"]);

        let mut attempts = Attempts::default();
        for raw in &results {
            attempts.record(&raw.told());
        }
        assert_eq!(
            attempts.outcome(),
            "failed",
            "a failed execution fails the attempt"
        );
    }

    #[test]
    fn a_dimension_is_summarised_over_the_tests_it_can_describe() {
        // A test whose reach nothing recorded contributes no hits. Counting it
        // in the denominator of a coverage percentage reported a package
        // covered entirely by parallel tests as covered 0.00% -- a wrong
        // number, which is worse than a missing one, because it reads as a
        // suite that tests nothing.
        let exact = |id: &str, kind: &str| TestCoverageResult {
            id: id.into(),
            name: id.into(),
            file: None,
            title: None,
            retries: vec![],
            attempts: vec![],
            outcome: "passed".into(),
            provenance: TestProvenance {
                runner: "go-test".into(),
                kind: kind.into(),
                project: None,
                source: String::new(),
                tags: Vec::new(),
            },
            role: "test".into(),
            attribution: ATTRIBUTION_EXACT.into(),
            hits: vec![],
            decisions: vec![],
            lines: vec![],
            duration_ms: None,
        };
        let mut run_wide = exact("parallel", "unit");
        run_wide.attribution = ATTRIBUTION_RUN_WIDE.into();

        // Whose coverage it is, and whether all of it is there, are separate
        // questions, and conflating them gets one of them wrong.
        //
        // `partial` coverage is the test's own -- Ruby credits a line to the
        // first test that reaches it, and that crediting is true -- so it
        // counts in a percentage, and a union over such tests is a union of
        // things that happened. What it cannot support is the opposite
        // inference: that a test not recorded against a line did not run it.
        assert!(coverage_is_its_own(&exact("serial", "unit").attribution));
        assert!(coverage_is_its_own(ATTRIBUTION_PARTIAL));
        assert!(!coverage_is_its_own(&run_wide.attribution));

        assert!(coverage_is_complete(ATTRIBUTION_EXACT));
        assert!(!coverage_is_complete(ATTRIBUTION_PARTIAL));
        assert!(!coverage_is_complete(ATTRIBUTION_RUN_WIDE));

        // A test's records merge to the least exact claim among them, in
        // whichever order they arrive.
        for (left, right, merged) in [
            (ATTRIBUTION_EXACT, ATTRIBUTION_PARTIAL, ATTRIBUTION_PARTIAL),
            (ATTRIBUTION_PARTIAL, ATTRIBUTION_EXACT, ATTRIBUTION_PARTIAL),
            (
                ATTRIBUTION_PARTIAL,
                ATTRIBUTION_RUN_WIDE,
                ATTRIBUTION_RUN_WIDE,
            ),
            (ATTRIBUTION_EXACT, ATTRIBUTION_EXACT, ATTRIBUTION_EXACT),
        ] {
            assert_eq!(least_exact(left, right), merged);
        }

        // And a frontend that has never heard of the field keeps its meaning:
        // absent is exact, so nothing already measured changes shape.
        assert!(coverage_is_its_own(""));
        assert!(coverage_is_complete(""));
    }

    /// Recognized JSONL evidence ends with a newline, holds a record, and
    /// has no blank line; the MC/DC files are told by their names.
    #[test]
    fn jsonl_evidence_is_refused_for_each_way_it_can_be_malformed() {
        let entry = |contents: &str| EvidenceArchiveEntry {
            path: "probe.jsonl".into(),
            contents: contents.as_bytes().to_vec(),
        };
        let read = |contents: &str| match parse_json_lines::<serde_json::Value>(std::iter::once(
            &entry(contents),
        )) {
            Ok(records) => format!("{} records", records.len()),
            Err(ReportError::InvalidJson { reason, .. }) => reason,
            Err(error) => format!("{error:?}"),
        };
        assert_eq!(read("{}\n{}\n"), "2 records");
        // A shared file can span many parse groups. Keep order, and
        // report errors at their original line even at a group boundary.
        let long = format!("\"{}\"\n", "a".repeat(512 * 1024)).repeat(9);
        let journal = entry(&format!("{long}42\n"));
        let parsed = parse_json_lines::<Value>([&journal].into_iter()).unwrap();
        assert_eq!(parsed.len(), 10);
        assert_eq!(parsed[9], 42);
        assert!(read(&format!("{long}bad\n")).contains("invalid JSONL record at line 10"));
        assert!(read(&format!("{long}\n")).contains("blank JSONL record at line 10"));
        assert!(read(&format!("{long}bad")).contains("must end with a newline"));
        assert!(read("{}").contains("must end with a newline"));
        assert!(read("\n").contains("at least one record"));
        assert!(read("{}\n\n{}\n").contains("blank JSONL record at line 2"));
        assert!(read("{}\nnope\n").contains("invalid JSONL record at line 2"));
        for (path, result, journal) in [
            ("mcdc.json", true, false),
            ("worker/mcdc.json", true, false),
            ("xmcdc.json", false, false),
            ("mcdc.jsonl", false, true),
            ("worker-1.mcdc.jsonl", false, true),
            ("mcdc.jsonl.gz", false, false),
        ] {
            assert_eq!(
                (is_mcdc_result(path), is_mcdc_journal(path)),
                (result, journal),
                "{path}"
            );
        }
    }

    fn decision_meta(id: &str, file: &str) -> DecisionMeta {
        DecisionMeta {
            id: id.into(),
            file: file.into(),
            line: 1,
            column: 0,
            source: "ready".into(),
            conditions: vec!["ready".into()],
            kind: "if".into(),
        }
    }

    #[test]
    fn the_list_can_use_the_null_arm_that_was_measured() {
        let manifest = serde_json::from_value(serde_json::json!({
            "points": [], "decisions": [],
            "branches": [{
                "id": "b", "file": "Shop.cs", "line": 1, "column": 1,
                "kind": "logical-value", "source": "x ?? 0",
                "alternatives": [{"id": "b:null", "label": "null"}]
            }]
        }))
        .unwrap();
        assert!(mutation_sites(&manifest)["Shop.cs"].contains("b:null"));
    }

    fn manifest_of(decisions: Vec<DecisionMeta>, branches: Vec<BranchMeta>) -> CoverageManifest {
        CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions,
            points: vec![point("work", 2)],
            branches,
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        }
    }

    /// A record hook evidence wrote without a status goes with the attempt
    /// the runner reported; an attempt with none reported did not pass.
    #[test]
    fn a_record_without_a_status_passes_with_its_attempt_and_not_alone() {
        let mut companion = raw("checkout", 0, "passed", &["work"]);
        companion.status = None;
        let mut alone = raw("refund", 0, "passed", &["work"]);
        alone.status = None;
        let results = [raw("checkout", 0, "passed", &[]), companion, alone];
        let passing = passing_coverage_results(&results)
            .iter()
            .map(|raw| (raw.test.as_str(), raw.status.is_some()))
            .collect::<Vec<_>>();
        assert_eq!(passing, [("checkout", true), ("checkout", false)]);
    }

    /// A decision a test listed with no vector it saw was not executed by
    /// that test; one in a file the manifest does not hold, named in a
    /// phase's snapshot, is passed over.
    #[test]
    fn a_decision_without_vectors_or_outside_the_manifest_executes_nothing() {
        let manifest = manifest_of(vec![decision_meta("ready", "src/app.js")], Vec::new());
        let mut test = phase_snapshot();
        test.runtime[0].decisions = vec![
            DecisionSnapshot {
                id: "ready".into(),
                vectors: Vec::new(),
            },
            DecisionSnapshot {
                id: "vendored".into(),
                vectors: vec![McdcVector {
                    values: vec![Some(true)],
                    outcome: true,
                }],
            },
        ];
        let view = create_coverage_view(&manifest, &[test], "time").unwrap();
        assert_eq!(view.decisions.len(), 1);
        assert!(!view.decisions[0].executed);
        assert!(view.decisions[0].tests.is_empty());
        assert!(view.points[0].covered);
    }

    fn phase_snapshot() -> RawTestResult {
        let mut test = raw("test", 0, "passed", &["work"]);
        test.phases = vec![CoveragePhase {
            id: "test:call".into(),
            kind: "test".into(),
            operation: "call".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: 0,
            ended_at_ms: Some(1),
            status: Some("passed".into()),
            error: None,
        }];
        test.runtime[0].phase_id = Some("test:call".into());
        test
    }

    fn scoped_attempt() -> RawTestResult {
        let mut test = phase_snapshot();
        test.runtime[0].phase_id = None;
        test.scope = Some(ExecutionScope {
            version: 1,
            run_id: "run".into(),
            worker_id: "one".into(),
            test_id: "test".into(),
            test_key: "test".into(),
            retry: 0,
            attempt_id: "a".into(),
        });
        test
    }

    #[test]
    fn packing_counts_each_decision_id_once_for_all_its_vectors() {
        let manifest = manifest_of(vec![decision_meta("ready", "src/app.js")], vec![]);
        let mut test = phase_snapshot();
        test.runtime[0].decisions.push(DecisionSnapshot {
            id: "ready".into(),
            vectors: [false, true]
                .into_iter()
                .map(|value| McdcVector {
                    values: vec![Some(value)],
                    outcome: value,
                })
                .collect(),
        });
        // A hit and a decision each name one id per result. The second
        // vector does not repeat the id.
        let tests = vec![test; 8];
        assert_eq!(crate::result_ids::repeated(&manifest, &tests[..7], 0), None);
        assert_eq!(
            crate::result_ids::repeated(&manifest, &tests, 0),
            Some(vec!["ready", "work"])
        );
    }

    #[test]
    fn compact_events_count_towards_packing_the_archive() {
        let manifest = manifest_of(vec![], vec![]);
        let test = scoped_attempt();
        let mut events = AttemptEvents::default();
        let ids = |events: &AttemptEvents| {
            crate::result_ids::repeated(&manifest, std::slice::from_ref(&test), events.count())
        };
        // One hit alone is below the threshold. Seven events witnessing
        // that hit bring the one id up to eight references.
        assert_eq!(ids(&events), None);
        let witnessed = (1..=7)
            .map(|sequence| EventRef {
                phase: 0,
                sequence,
                reference: 0,
            })
            .collect();
        events.keep(&test, witnessed);
        assert_eq!(ids(&events), Some(vec!["work"]));
        events.take(&test);
        assert_eq!(ids(&events), None);
    }

    // Only the native runner supplies this table. It must never silently
    // replace one attempt's assertion references with another's.
    #[test]
    #[should_panic(expected = "duplicate native attempt")]
    fn two_records_cannot_claim_the_same_native_attempt() {
        let test = scoped_attempt();
        let mut events = AttemptEvents::default();
        events.keep(&test, vec![]);
        events.keep(&test, vec![]);
    }

    #[test]
    fn wide_decisions_keep_the_first_occurrence_of_each_vector() {
        let vectors = (0..12)
            .map(|bits| McdcVector {
                values: (0..4).map(|bit| Some(bits & (1 << bit) != 0)).collect(),
                outcome: bits > 0,
            })
            .collect::<Vec<_>>();
        let mut ordered = OrderedVectors::default();
        for vector in vectors.iter().cycle().take(24) {
            ordered.insert(vector);
        }
        assert_eq!(ordered.values, vectors);
    }

    #[test]
    fn a_declined_decision_leaves_the_test_and_phase_together() {
        let mut manifest = manifest_of(
            vec![
                decision_meta("declined", "lib/nested.rb"),
                decision_meta("kept", "lib/nested.rb"),
            ],
            Vec::new(),
        );
        manifest.unmeasured.push("declined".into());
        let empty = create_coverage_view(&manifest, &[], "time").unwrap();
        assert_eq!(empty.summary.unmeasured_obligations, Some(1));
        assert_eq!(empty.decisions.len(), 1);
        assert!(empty.tests.is_empty());
        assert!(empty.phases.is_empty());

        let mut test = phase_snapshot();
        test.runtime[0].decisions = ["declined", "kept"]
            .map(|id| DecisionSnapshot {
                id: id.into(),
                vectors: vec![McdcVector {
                    values: vec![Some(true)],
                    outcome: true,
                }],
            })
            .into();
        let view = create_coverage_view(&manifest, &[test], "time").unwrap();
        assert_eq!(view.summary.unmeasured_obligations, Some(1));
        assert_eq!(view.decisions.len(), 1);
        assert_eq!(view.decisions[0].meta.id, "kept");
        assert_eq!(view.tests[0].decisions.len(), 1);
        assert_eq!(view.tests[0].decisions[0].id, "kept");
        assert_eq!(view.phases[0].decisions, view.tests[0].decisions);
    }

    /// A test's decisions are named by their own ids, in id order, with the
    /// vectors it saw of each, whatever the manifest's order and the order
    /// the view sorts its decisions in.
    #[test]
    fn a_tests_decisions_keep_their_ids_and_vectors_in_id_order() {
        let manifest = manifest_of(
            vec![
                decision_meta("middle", "src/z.js"),
                decision_meta("late", "src/a.js"),
                decision_meta("early", "src/m.js"),
            ],
            Vec::new(),
        );
        let vector = |value: bool| McdcVector {
            values: vec![Some(value)],
            outcome: value,
        };
        let mut test = phase_snapshot();
        test.runtime[0].decisions = vec![
            DecisionSnapshot {
                id: "middle".into(),
                vectors: vec![vector(true), vector(false), vector(true)],
            },
            DecisionSnapshot {
                id: "early".into(),
                vectors: vec![vector(false)],
            },
        ];
        let view = create_coverage_view(&manifest, &[test], "time").unwrap();
        assert_eq!(view.phases[0].decisions, view.tests[0].decisions);
        assert_eq!(view.phases[0].explicit_events, 5);
        let decisions = view.tests[0]
            .decisions
            .iter()
            .map(|decision| (decision.id.as_str(), decision.vectors.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            [
                ("early", vec![vector(false)]),
                ("middle", vec![vector(true), vector(false)]),
            ]
        );
    }

    #[test]
    fn a_server_record_of_an_unknown_type_is_refused() {
        let manifest = manifest_of(Vec::new(), Vec::new());
        let mut test = raw("test", 0, "passed", &[]);
        test.server = vec![ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: "trace".into(),
                vector: None,
                id: Some("work".into()),
                outcome: None,
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: None,
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        }];
        assert!(matches!(
            create_coverage_view(&manifest, &[test], "time"),
            Err(ReportError::InvalidServerRecord(kind)) if kind == "trace"
        ));
    }

    /// Only a branch whose every outcome is declined is declined itself: one
    /// declared with no outcomes has none to decline.
    #[test]
    fn a_branch_without_outcomes_is_never_declined_whole() {
        let branch = |id: &str, alternatives: &[&str]| BranchMeta {
            id: id.into(),
            kind: "if".into(),
            file: "src/app.js".into(),
            line: 3,
            column: 0,
            source: "if (ready)".into(),
            alternatives: alternatives
                .iter()
                .map(|alternative| BranchAlternativeMeta {
                    id: (*alternative).into(),
                    label: (*alternative).into(),
                })
                .collect(),
        };
        let mut manifest = manifest_of(
            Vec::new(),
            vec![branch("empty", &[]), branch("gone", &["gone:then"])],
        );
        manifest.unmeasured = vec!["gone:then".into()];
        let view =
            create_coverage_view(&manifest, &[raw("test", 0, "passed", &[])], "time").unwrap();
        let ids = view
            .branches
            .iter()
            .map(|branch| branch.meta.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["empty"]);
    }

    /// Two executions of one test under one identity keep apart even where
    /// a phase's name already carries the suffix a repeat would take.
    #[test]
    fn a_repeat_skips_a_suffix_a_phase_already_has() {
        let record = |phases: &[&str]| -> RawTestResult {
            serde_json::from_value(serde_json::json!({
                "test": "parse",
                "retry": 0,
                "status": "passed",
                "phases": phases.iter().map(|id| serde_json::json!({
                    "id": id, "kind": "assertion", "operation": "expect", "startedAtMs": 0
                })).collect::<Vec<_>>(),
            }))
            .unwrap()
        };
        let mut results = vec![record(&["p", "p~2"]), record(&["p"])];
        separate_repeated_executions(&mut results);
        assert_eq!(results[1].phases[0].id, "p~3");
    }

    /// A large invalid journal is read and refused before the next
    /// result, even though a batch normally parses results first.
    #[test]
    fn one_large_journal_ends_a_batch_on_its_own() {
        let request = ArchiveReportRequest {
            archive_path: PathBuf::new(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        };
        let entries = [
            EvidenceArchiveEntry {
                path: "a.mcdc.jsonl".into(),
                contents: vec![0; 32 << 20],
            },
            EvidenceArchiveEntry {
                path: "b/mcdc.json".into(),
                contents: b"{".to_vec(),
            },
        ];
        let error = archive_request_from(&request, None, |visit| {
            entries.iter().try_for_each(|entry| visit(entry.clone()))
        })
        .err();
        assert!(matches!(error,Some(ReportError::InvalidJson{path,..}) if path == "a.mcdc.jsonl"));
    }

    #[test]
    fn inline_server_blocks_keep_order_and_validate_each_reference() {
        let mut result = serde_json::to_value(raw("t", 0, "passed", &[])).unwrap();
        let scope = serde_json::json!({
            "version":1,"runId":"run","workerId":"w","testId":"t","testKey":"t","retry":0,"attemptId":"a"
        });
        // A scope alone declares the writer. An empty block or row
        // between observations must not change their order or timestamps.
        result["server"] = serde_json::json!({"scope":scope, "blocks":[]});
        let empty = read_result(&result).unwrap();
        let header = serde_json::json!({"type":"inline-values","scope":scope});
        assert_eq!(
            serde_json::to_value(empty.server).unwrap(),
            serde_json::json!([header])
        );
        let empty_block = serde_json::json!({"probes":[], "phases":[], "rows":[]});
        let mut block = serde_json::json!({
            "phases": [null, "assertion"],
            "probes": [{"type":"hit","id":"a"}, {"type":"logical","id":"b","outcome":"RT"}],
            "rows": [[0,9,[0]],[1,7,[1,0]],[1,8,[0]],[0,11,[]]]
        });
        result["server"] = serde_json::json!({"scope":scope, "blocks":[block, empty_block, block]});
        let read = read_result(&result).unwrap();
        let mut events = vec![header];
        for _ in 0..2 {
            events.extend([
                serde_json::json!({"type":"hit","id":"a","timestampMs":9,"scope":scope}),
                serde_json::json!({"type":"logical","id":"b","outcome":"RT","timestampMs":7,"phaseId":"assertion","scope":scope}),
                serde_json::json!({"type":"hit","id":"a","timestampMs":7,"phaseId":"assertion","scope":scope}),
                serde_json::json!({"type":"hit","id":"a","timestampMs":8,"phaseId":"assertion","scope":scope}),
            ]);
        }
        assert_eq!(
            serde_json::to_value(&read.server).unwrap(),
            serde_json::Value::Array(events)
        );
        for (row, message) in [
            ((0, 1, [0, 2]), "unknown inline server probe"),
            ((2, 1, [0, 0]), "unknown inline server phase"),
        ] {
            block["rows"][2] = serde_json::json!(row);
            result["server"]["blocks"][2] = block.clone();
            assert!(read_result(&result).unwrap_err().contains(message));
        }
        result["server"] = serde_json::json!({});
        assert!(read_result(&result).is_err());
    }

    /// A log's numbers, as "The log" in the runtime has them.
    fn numbered_hit(point: usize) -> usize {
        4 * point
    }
    fn numbered_selection(point: usize, outcome: usize) -> usize {
        4 * (4 * point + outcome) + 1
    }
    fn numbered_vector(decision: usize, encoded: usize, outcome: usize) -> usize {
        4 * (DECISION_KEYS * decision + 2 * encoded + outcome) + 2
    }
    fn described_probe(index: usize) -> usize {
        4 * index + 3
    }

    /// `log` as it is written, from the lists 5.2.14 wrote.
    fn as_text(log: &serde_json::Value) -> serde_json::Value {
        fn write(text: &mut String, mut number: i64) {
            while number > 31 {
                text.push(char::from(b']' + (number % 32) as u8));
                number /= 32;
            }
            text.push(char::from(b'#' + number as u8));
        }
        let apart = |distance: i64| match distance {
            ..0 => -2 * distance - 1,
            _ => 2 * distance,
        };
        let (mut text, mut starts) = (String::new(), Vec::new());
        let (mut point, mut decision) = (0, 0);
        for id in log["ids"].as_array().unwrap() {
            starts.push(text.len());
            let id = id.as_i64().unwrap();
            let rest = id / 4;
            match id % 4 {
                0 => {
                    write(&mut text, 4 * apart(rest - point));
                    point = rest;
                }
                1 => {
                    write(&mut text, 4 * (4 * apart(rest / 4 - point) + rest % 4) + 1);
                    point = rest / 4;
                }
                2 => {
                    let keys = DECISION_KEYS as i64;
                    write(&mut text, 4 * apart(rest / keys - decision) + 2);
                    write(&mut text, rest % keys);
                    decision = rest / keys;
                }
                _ => write(&mut text, id),
            }
        }
        let rows = log["modules"].as_array().unwrap().iter().map(|row| {
            let fields = row.as_array().unwrap().iter();
            let fields = fields.map(|field| field.to_string().replace('"', ""));
            fields.collect::<Vec<_>>().join(" ")
        });
        let mut written = log.clone();
        written["modules"] = rows.collect::<Vec<_>>().join(",").into();
        written["ids"] = text.into();
        for mark in written["marks"].as_array_mut().unwrap() {
            let at = mark[0].as_u64().unwrap() as usize;
            mark[0] = starts[at].into();
        }
        written
    }

    #[test]
    fn a_log_as_text_is_the_list_5_2_14_wrote_or_refused() {
        use serde_json::json;
        // What the runtime's own test has it write (server-attempt-records).
        let log = json!({
            "modules": [["00000000000000aa", 0, 8, 0, 1]], "probes": [], "contexts": [{}],
            "marks": [[0, 0, 1], [1, 0, 1], [2, 0, 1]],
            "ids": [numbered_hit(0), numbered_hit(1), numbered_vector(0, 14, 1)]
        });
        let written = as_text(&log);
        assert_eq!(written["ids"], "#+%@");
        assert_eq!(written["modules"], "00000000000000aa 0 8 0 1");
        // Numbers of every length and both directions, the most a process has.
        let most = (1 << 45) - 1;
        let far = json!({
            "modules": [["a key, of old", 0, most + 1, 0, most + 1], ["", 5, 6, 7, 8]], "probes": [], "contexts": [],
            "marks": [[0, 0, 5], [3, 0, 0], [4, 0, -5], [8, 0, 1]],
            "ids": [
                numbered_hit(most), numbered_hit(0), numbered_selection(most, 3), numbered_selection(0, 2),
                numbered_vector(most, 3usize.pow(6) + 1, 0), numbered_vector(0, 1, 0), described_probe(most),
                numbered_hit(33), numbered_hit(1000), numbered_hit(999), numbered_vector(1, 728, 1),
            ]
        });
        let mut keyed = far.clone();
        keyed["modules"][0][0] = "a key of old".into();
        for log in [&log, &keyed] {
            let [text, list] = [&as_text(log), log]
                .map(|log| serde_json::from_value::<ProbeLog>(log.clone()).unwrap());
            assert_eq!(text.modules, list.modules);
            assert_eq!(text.marks, list.marks);
            assert_eq!(text.ids, list.ids);
        }
        let ids = "a log's ids out of form";
        let modules = "a log's modules out of form";
        let place = "a log mark out of place";
        for (field, value, message) in [
            // No digit, none after one that says so, and too many.
            ("ids", json!("#+ %@"), ids),
            ("ids", json!("#+\\"), ids),
            ("ids", json!("]"), ids),
            ("ids", json!("]]]]]]]]]]#"), ids),
            // Before the first point, and further than any goes.
            ("ids", json!("'"), ids),
            ("ids", json!("4"), ids),
            ("ids", json!("y||||||||B"), ids),
            ("ids", json!("u||||||||Bu||||||||Bu||||||||B"), ids),
            ("ids", json!("%"), ids),
            ("ids", json!(")@"), ids),
            // Decisions have fewer keys.
            ("ids", json!("%ax%"), ids),
            ("ids", json!([1.5]), "did not match any variant"),
            ("ids", json!("#+"), place),
            ("marks", json!([[0, 0, 1], [3, 0, 1]]), place),
            ("marks", json!([[0, 0, 1], [0, 0, 1]]), place),
            ("modules", json!("m 1 2 3"), modules),
            ("modules", json!("m 1 2 3 4,m x 2 3 4"), modules),
            ("modules", json!("m 1 x 3 4"), modules),
            ("modules", json!("m 1 2 -3 4"), modules),
            ("modules", json!("m 1 2 3 "), modules),
        ] {
            let mut changed = written.clone();
            changed[field] = value.clone();
            let refused = serde_json::from_value::<ProbeLog>(changed).err().unwrap();
            assert!(refused.to_string().contains(message), "{value}: {refused}");
        }
    }

    #[test]
    fn a_server_log_names_what_its_numbers_are_and_when_and_where_each_was_seen() {
        let mut result = serde_json::to_value(raw("t", 0, "passed", &[])).unwrap();
        let scope = serde_json::json!({
            "version":1,"runId":"run","workerId":"w","testId":"t","testKey":"t","retry":0,"attemptId":"a"
        });
        let log = serde_json::json!({
            // In the order the test came to them. The process has modules
            // between these, and some without a point or a decision.
            "modules": [["n", 13, 2, 8, 2], ["none", 13, 0, 8, 0], ["m", 10, 3, 7, 1]],
            "probes": [{"type":"hit","id":"a"}, {"type":"comparison","id":"b","outcome":"lt"}],
            "contexts": [{"phaseId":"assertion"}, {}, {"phaseId":"assertion","request":3}],
            // A clock can go back.
            "marks": [[0, 1, 1000], [2, 0, 5], [6, 2, -7], [8, 0, 0]],
            "ids": [
                numbered_hit(10),
                numbered_hit(14),
                described_probe(1),
                numbered_selection(12, 3),
                numbered_selection(13, 0),
                // In base three under a leading 1, the first condition lowest: 12
                // is one condition true, 110 one not evaluated and one false.
                numbered_vector(7, 3 + 2, 1),
                numbered_vector(9, 9 + 3, 0),
                numbered_hit(14),
                described_probe(0),
            ]
        });
        result["server"] = serde_json::json!({"scope":scope, "log":log});
        let read = read_result(&result).unwrap();
        let mut written = result.clone();
        written["server"]["log"] = as_text(&log);
        assert_eq!(read, read_result(&written).unwrap());
        let events = [
            serde_json::json!({"type":"inline-values"}),
            serde_json::json!({"type":"hit","id":"~pm.0","timestampMs":1000}),
            serde_json::json!({"type":"hit","id":"~pn.1","timestampMs":1000}),
            serde_json::json!({"type":"comparison","id":"b","outcome":"lt","timestampMs":1005,"phaseId":"assertion"}),
            serde_json::json!({"type":"logical","id":"~pm.2","outcome":"RT","timestampMs":1005,"phaseId":"assertion"}),
            serde_json::json!({"type":"logical","id":"~pn.0","outcome":"SF","timestampMs":1005,"phaseId":"assertion"}),
            serde_json::json!({"type":"decision","id":"~dm.0","vector":{"values":[true],"outcome":true},"timestampMs":1005,"phaseId":"assertion"}),
            serde_json::json!({"type":"decision","id":"~dn.1","vector":{"values":[null,false],"outcome":false},"timestampMs":998,"phaseId":"assertion","request":3}),
            serde_json::json!({"type":"hit","id":"~pn.1","timestampMs":998,"phaseId":"assertion","request":3}),
            serde_json::json!({"type":"hit","id":"a","timestampMs":998,"phaseId":"assertion"}),
        ]
        .map(|mut event| {
            event["scope"] = scope.clone();
            event
        });
        assert_eq!(
            serde_json::to_value(&read.server).unwrap(),
            serde_json::json!(events)
        );
        // One description of a probe, and one of where and when.
        let shared = |a: usize, b: usize| {
            let [a, b] = [&read.server[a], &read.server[b]];
            (
                std::sync::Arc::ptr_eq(&a.probe, &b.probe),
                std::sync::Arc::ptr_eq(&a.context, &b.context),
            )
        };
        assert_eq!(shared(2, 8), (true, false));
        assert_eq!(shared(7, 8), (false, true));
        // Nothing reached is nothing said.
        result["server"] = serde_json::json!({
            "scope":scope, "log":{"modules":[], "probes":[], "contexts":[{}], "marks":[], "ids":[]}
        });
        assert_eq!(read_result(&result).unwrap().server.len(), 1);
        // A result is read whole, or not at all.
        result["server"]["log"]["marks"] = serde_json::json!([[0, 0, 5]]);
        result["server"]["log"]["ids"] = serde_json::json!([numbered_hit(0)]);
        assert!(
            read_result(&result)
                .unwrap_err()
                .contains("unknown log probe")
        );
    }

    #[test]
    fn a_server_log_that_names_what_it_does_not_hold_is_refused() {
        let read = |marks: &[(usize, usize, i64)], ids: &[usize]| {
            let mut records = Vec::new();
            let log = ProbeLog {
                modules: vec![
                    ("m".to_owned(), 1, 3, 1, 3),
                    ("n".to_owned(), 5, usize::MAX, 5, 2),
                ],
                probes: vec![ServerProbe {
                    record_type: "hit".into(),
                    vector: None,
                    id: Some("a".into()),
                    outcome: None,
                }],
                contexts: vec![LogContext {
                    phase_id: None,
                    request: None,
                }],
                marks: marks.to_vec(),
                ids: ids.to_vec(),
            };
            let checked = log.check();
            let read = log.read(&None, &mut records);
            assert_eq!(checked, read);
            read.map(|()| records.len())
        };
        let start = [(0, 0, 1)];
        assert_eq!(read(&start, &[numbered_hit(3), described_probe(0)]), Ok(2));
        for unknown in [
            described_probe(1),
            // Before the first module, between two, and past the last.
            numbered_hit(0),
            numbered_hit(4),
            numbered_selection(4, 2),
            numbered_vector(0, 5, 1),
            numbered_vector(4, 5, 1),
            numbered_vector(7, 5, 1),
            // Neither has the leading 1.
            numbered_vector(1, 0, 1),
            numbered_vector(1, 2, 0),
        ] {
            assert_eq!(
                read(&start, &[numbered_hit(3), unknown]),
                Err("unknown log probe"),
                "{unknown}"
            );
        }
        let ids = [numbered_hit(1); 3];
        for (marks, message) in [
            (&[(0, 1, 1)][..], "unknown log context"),
            (&[], "a log without a first mark"),
            (&[(1, 0, 1)], "a log without a first mark"),
            (&[(0, 0, 1), (3, 0, 1)], "a log mark out of place"),
            (&[(0, 0, 1), (0, 0, 1)], "a log mark out of place"),
            (
                &[(0, 0, 1), (2, 0, 1), (1, 0, 1)],
                "a log mark out of place",
            ),
        ] {
            assert_eq!(read(marks, &ids), Err(message), "{marks:?}");
        }
        assert_eq!(
            read(&[(0, 0, i64::MAX), (1, 0, 1), (2, 0, 1)], &ids),
            Ok(3),
            "a time no clock has is no reason to fail"
        );
    }

    /// A process that is killed while it writes leaves a line cut short: that
    /// line is lost, and no other.
    #[test]
    fn a_server_journal_holds_logs_and_the_records_of_older_releases() {
        let scope = |attempt: &str| serde_json::json!({"version":1,"runId":"run","workerId":"w","testId":"t","testKey":"t","retry":0,"attemptId":attempt});
        let log = |ids: &[usize]| {
            serde_json::json!({"log":{
                "modules":[["m", 0, 2, 0, 0]], "probes":[], "contexts":[{}], "marks":[[0, 0, 5]], "ids":ids
            }})
            .to_string()
        };
        let whole = log(&[numbered_hit(0), numbered_hit(1)]);
        let lines = [
            whole.clone(),
            serde_json::json!({"type":"values","scope":scope("a")}).to_string(),
            whole.clone(),
            // Its first record could be read, and is not half of a line.
            log(&[numbered_hit(0), numbered_hit(2)]),
            whole[..whole.len() - 9].to_owned(),
            serde_json::json!({"type":"hit","id":"old","timestampMs":6}).to_string(),
            serde_json::json!({"type":"values","scope":scope("b")}).to_string(),
            log(&[numbered_hit(1)]),
            String::new(),
        ];
        let read = read_server_journal(lines.join("\n").as_bytes());
        assert_eq!((read.corrupt_records, read.corrupt_files), (2, 1));
        let seen = read
            .records
            .iter()
            .map(|record| {
                (
                    record.record_type.as_str(),
                    record.id.as_deref().unwrap_or_default(),
                    record
                        .context
                        .scope
                        .as_ref()
                        .map_or("", |scope| scope.attempt_id.as_str()),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            seen,
            [
                ("hit", "~pm.0", ""),
                ("hit", "~pm.1", ""),
                ("values", "", "a"),
                ("hit", "~pm.0", "a"),
                ("hit", "~pm.1", "a"),
                ("hit", "old", "a"),
                ("values", "", "b"),
                ("hit", "~pm.1", "b"),
            ]
        );
        let clean = read_server_journal(format!("{whole}\n").as_bytes());
        assert_eq!(
            (
                clean.records.len(),
                clean.corrupt_records,
                clean.corrupt_files
            ),
            (2, 0, 0)
        );
    }

    #[test]
    fn server_records_share_equal_scopes_but_keep_changes_and_omissions() {
        let mut result = serde_json::to_value(raw("t", 0, "passed", &[])).unwrap();
        let scoped = |attempt: &str| {
            serde_json::json!({"type":"hit","id":"s","scope":{
                "version":1,"runId":"run","workerId":"w","testId":"t","testKey":"t","retry":0,"attemptId":attempt
            }})
        };
        let mut later = scoped("b");
        later["timestampMs"] = 4.into();
        let mut request = later.clone();
        request["request"] = 7.into();
        let mut phased = request.clone();
        phased["phaseId"] = "assertion".into();
        let records = serde_json::json!([scoped("a"), scoped("a"), scoped("b"),
            later, request, phased, {"type":"hit","id":"s"}]);
        result["server"] = records.clone();
        let read = read_result(&result).unwrap();
        let scope = |i: usize| read.server[i].context.scope.as_ref().unwrap();
        assert!(std::sync::Arc::ptr_eq(scope(0), scope(1)));
        assert_ne!(scope(1), scope(2));
        assert!(std::sync::Arc::ptr_eq(
            &read.server[0].context,
            &read.server[1].context
        ));
        assert!(std::sync::Arc::ptr_eq(scope(2), scope(5)));
        assert_eq!(serde_json::to_value(read.server).unwrap(), records);
        let repeated = serde_json::json!({"type":"hit","id":"s","scope":"previous"});
        result["server"] =
            serde_json::json!([scoped("a"), repeated, repeated, scoped("b"), repeated]);
        let expanded = read_result(&result).unwrap();
        assert_eq!(
            serde_json::to_value(expanded.server).unwrap(),
            serde_json::json!([
                scoped("a"),
                scoped("a"),
                scoped("a"),
                scoped("b"),
                scoped("b")
            ])
        );
        for records in [
            serde_json::json!([repeated]),
            serde_json::json!([scoped("a"),{"type":"hit","id":"s"},repeated]),
        ] {
            result["server"] = records;
            assert!(
                read_result(&result)
                    .unwrap_err()
                    .contains("missing previous scope")
            );
        }
        result["server"] = serde_json::json!([scoped("a"), {"type":"hit","scope":{}}]);
        let error = read_result(&result).unwrap_err();
        assert!(error.contains("missing field `version`"));
        result["server"] = serde_json::json!([scoped("a"),{"id":"missing-kind"}]);
        let error = read_result(&result).unwrap_err();
        assert!(error.contains("missing field `type`"));
        result["server"] = serde_json::json!(42);
        let error = read_result(&result).unwrap_err();
        assert!(error.contains("an array of server records"));
    }

    /// A result that does not parse fails the archive, and the batches read
    /// after it are not parsed at all.
    #[test]
    fn a_result_that_does_not_parse_fails_however_many_follow_it() {
        let manifest = manifest_of(Vec::new(), Vec::new());
        let mut entries = vec![
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "a-broken/mcdc.json".into(),
                contents: b"{".to_vec(),
            },
        ];
        for index in 0..300 {
            entries.push(EvidenceArchiveEntry {
                path: format!("w{index:03}/mcdc.json"),
                contents: serde_json::to_vec(&raw(&format!("t{index}"), 0, "passed", &["work"]))
                    .unwrap(),
            });
        }
        let path = archive(entries);
        let result = analyze_coverage_archive(&ArchiveReportRequest {
            archive_path: path.clone(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        });
        assert!(
            matches!(&result, Err(ReportError::InvalidJson { path, .. }) if path.contains("a-broken")),
            "{:?}",
            result.err()
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// A process that records values notes it first; that note goes with
    /// its work to each test it is credited to, and stays with what is no
    /// test's.
    #[test]
    fn a_process_s_note_that_it_records_values_goes_with_its_work() {
        let record = |kind: &str, id: Option<&str>, at: Option<i64>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector: None,
                id: id.map(str::to_owned),
                outcome: (kind == "comparison").then(|| "lt".into()),
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: at,
                phase_id: None,
                scope: None,
                request: at.map(|at| at as u64),
            }
            .into(),
        };
        let mut first = raw("first", 0, "passed", &[]);
        first.phases = vec![CoveragePhase {
            id: "first-phase".into(),
            kind: "action".into(),
            operation: "get".into(),
            source: None,
            caused_by_phase_id: None,
            started_at_ms: 100,
            ended_at_ms: Some(200),
            status: None,
            error: None,
        }];
        let mut second = raw("second", 0, "passed", &[]);
        second.phases = vec![CoveragePhase {
            id: "second-phase".into(),
            started_at_ms: 300,
            ended_at_ms: Some(400),
            ..first.phases[0].clone()
        }];
        let mut results = vec![first, second];
        let left = credit_by_time(
            &mut results,
            vec![
                vec![
                    record(SERVER_VALUES_RECORD, None, None),
                    record("hit", Some("webhook"), Some(150)),
                    record("comparison", Some("src/a.js:1:1"), Some(150)),
                    record("hit", Some("later"), Some(500)),
                ],
                // An older runtime's process: no note.
                vec![record("hit", Some("old"), Some(350))],
            ],
        );
        let kinds = |records: &[ServerRecord]| {
            records
                .iter()
                .map(|record| record.record_type.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&results[0].server),
            ["hit", "comparison", SERVER_VALUES_RECORD]
        );
        assert_eq!(kinds(&results[1].server), ["hit"]);
        assert_eq!(kinds(&left), [SERVER_VALUES_RECORD, "hit"]);
    }

    /// A test's value records become one snapshot of its values, read as a
    /// test process's are; its hits, decisions and the note stay records,
    /// and the note covers nothing.
    #[test]
    fn a_test_s_value_records_become_a_snapshot_of_its_values() {
        let record = |kind: &str, id: Option<&str>, outcome: Option<&str>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector: None,
                id: id.map(str::to_owned),
                outcome: outcome.map(str::to_owned),
            }
            .into(),
            context: crate::coverage_report::ServerContext {
                timestamp_ms: Some(1),
                phase_id: None,
                scope: None,
                request: None,
            }
            .into(),
        };
        let mut valued = raw("valued", 0, "passed", &[]);
        valued.server = vec![
            record(SERVER_VALUES_RECORD, None, None),
            record("hit", Some("s"), None),
            record("comparison", Some("c"), Some("lt")),
            record("comparison", Some("c"), Some("eq")),
            record("comparison", Some("c"), Some("lt")),
            record("logical", Some("b"), Some("RT")),
            record("logical", Some("b"), Some("SF")),
        ];
        let plain = raw("plain", 0, "passed", &["s"]);
        let mut results = vec![valued, plain.clone()];
        fold_server_values(&mut results).unwrap();
        assert_eq!(
            results[0]
                .server
                .iter()
                .map(|record| record.record_type.as_str())
                .collect::<Vec<_>>(),
            [SERVER_VALUES_RECORD, "hit"]
        );
        let values = results[0].runtime.last().unwrap();
        assert_eq!(
            values.comparisons,
            [ComparisonSnapshot {
                id: "c".into(),
                outcomes: vec!["eq".into(), "lt".into()],
            }]
        );
        assert_eq!(
            values.logicals,
            [LogicalSnapshot {
                id: "b".into(),
                vectors: vec![
                    LogicalVector {
                        right: false,
                        truthy: false
                    },
                    LogicalVector {
                        right: true,
                        truthy: true
                    },
                ],
            }]
        );
        assert!(values.hits.is_empty() && values.phase_id.is_none());
        assert_eq!(results[1], plain);
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("s", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let report = analyze_coverage_results(&CoverageReportRequest {
            run_id: "run".into(),
            manifest,
            raw_results: results,
            generated_at: "time".into(),
            coverage_model: None,
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
        })
        .expect("the note is no coverage, and no error");
        assert_eq!(report.view.summary.statements.covered, 1);
        for (kind, outcome) in [("comparison", None), ("logical", Some("XX"))] {
            let mut broken = raw("broken", 0, "passed", &[]);
            broken.server = vec![record(kind, Some("c"), outcome)];
            assert!(matches!(
                fold_server_values(&mut [broken]),
                Err(ReportError::InvalidServerRecord(_))
            ));
        }
    }

    /// A mutant whose statement ran in a server process is decided from the
    /// values that process recorded, and stays unknown where its records do
    /// not say they carry values: an older runtime's.
    #[test]
    fn a_server_process_s_values_decide_its_mutants_and_an_older_runtime_s_silence_does_not() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("s", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let scope = ExecutionScope {
            version: 1,
            run_id: "run".into(),
            worker_id: "worker".into(),
            test_id: "t".into(),
            test_key: "t".into(),
            retry: 0,
            attempt_id: "attempt".into(),
        };
        let mut result = raw("t", 0, "passed", &[]);
        result.scope = Some(scope.clone());
        // Stored without its id, worked out from its place.
        let mutants = serde_json::json!({
            "schemaVersion": 1,
            "mutantSet": crate::js_mutants::MUTANT_SET,
            "files": {"src/app.js": [{
                "mutator": "EqualityOperator", "replacement": "<=",
                "start": [1, 1], "end": [1, 6], "original": "a < b",
                "operator": {"text": "<", "at": 2},
                "statement": "s", "compare": "src/app.js:1:1"
            }]},
        });
        let verdict = |records: &str| {
            let first = format!(
                "{{\"type\":\"hit\",\"id\":\"s\",\"scope\":{}}}\n",
                serde_json::to_string(&scope).unwrap()
            );
            let path = archive(vec![
                EvidenceArchiveEntry {
                    path: "manifest.json".into(),
                    contents: serde_json::to_vec(&manifest).unwrap(),
                },
                EvidenceArchiveEntry {
                    path: "worker/mcdc.json".into(),
                    contents: serde_json::to_vec(&result).unwrap(),
                },
                EvidenceArchiveEntry {
                    path: "mutants.json".into(),
                    contents: serde_json::to_vec(&mutants).unwrap(),
                },
                EvidenceArchiveEntry {
                    path: "server/run/attempt.jsonl".into(),
                    contents: format!("{first}{records}").into_bytes(),
                },
            ]);
            let report = analyze_coverage_archive(&ArchiveReportRequest {
                archive_path: path.clone(),
                run_id: "run".into(),
                generated_at: "time".into(),
                integrity: None,
                test_exit_code: ExitCodeInput::Missing,
                test_filter: None,
            })
            .unwrap();
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
            let mutation = report.mutation.expect("listed mutants");
            assert_eq!(report.view.summary.statements.covered, 1);
            let mutant = &mutation.mutants[0];
            assert_eq!(mutant.descriptor, "<=");
            (mutant.status, mutant.code.clone())
        };
        let values = "{\"type\":\"values\"}\n{\"type\":\"comparison\",\"id\":\"src/app.js:1:1\",\"outcome\":\"lt\"}\n";
        assert_eq!(
            verdict(values),
            (
                crate::coverage_index::MutantStatus::NotInfected,
                "operands-never-equal".into()
            )
        );
        // The same silence from a process that does not say it records values.
        assert_eq!(
            verdict(""),
            (
                crate::coverage_index::MutantStatus::Unknown,
                "server-process".into()
            )
        );
    }

    /// Filtering can remove a result before the selected test, but its
    /// setup stays. A journal split across batches still joins that setup
    /// once, and a request keeps its time and request number.
    #[test]
    fn a_plan_keeps_setup_and_requests_when_journals_span_batches() {
        let mut entries = vec![
            EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(&manifest_of(Vec::new(), Vec::new())).unwrap(),
            },
            EvidenceArchiveEntry {
                path: "server/writer.txt".into(),
                contents: b"no records".to_vec(),
            },
        ];
        for name in ["another", "load", "picked"] {
            let mut result = raw(name, 0, "passed", &[]);
            if name == "load" {
                result.role = "setup".into();
            }
            result.scope = Some(ExecutionScope {
                version: 1,
                run_id: "run".into(),
                worker_id: "worker".into(),
                test_id: name.into(),
                test_key: name.into(),
                retry: 0,
                attempt_id: name.into(),
            });
            if name == "load" {
                for id in ["first", "load"] {
                    result.server.push(serde_json::from_value(serde_json::json!({"type":"hit","id":id,"timestampMs":7,"request":3,"scope":result.scope})).unwrap());
                }
            }
            entries.push(EvidenceArchiveEntry {
                path: format!("{name}/mcdc.json"),
                contents: serde_json::to_vec(&result).unwrap(),
            });
            let work = serde_json::json!({"type":"hit","id":name,"timestampMs":7,"request":3,"scope":result.scope});
            for file in 0..33 {
                entries.push(EvidenceArchiveEntry {
                    path: format!("server/{name}-{file}.jsonl"),
                    contents: format!("{work}\n").into_bytes(),
                });
            }
        }
        let path = archive(entries);
        let mut request = ArchiveReportRequest {
            archive_path: path.clone(),
            run_id: "run".into(),
            generated_at: "time".into(),
            integrity: None,
            test_exit_code: ExitCodeInput::Missing,
            test_filter: None,
        };
        let (all, ..) = archive_tests_and_mutants(&request).unwrap();
        let setup = all.iter().find(|raw| raw.role == "setup").unwrap();
        assert_eq!(
            setup
                .server
                .iter()
                .map(|record| record.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["first", "load"]
        );
        request.test_filter = Some(TestFilter {
            titles: vec!["picked".into()],
            ..Default::default()
        });
        let (picked, ..) = archive_tests_and_mutants(&request).unwrap();
        assert_eq!(picked.len(), 2);
        assert_eq!(&picked[0], setup);
        assert_eq!(picked[1].server.len(), 1);
        let record = &picked[1].server[0];
        assert_eq!(record.id.as_deref(), Some("picked"));
        assert_eq!(
            (record.context.request, record.context.timestamp_ms),
            (Some(3), Some(7))
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn planning_rejects_bad_values_in_inline_and_journal_server_work() {
        let scope = ExecutionScope {
            version: 1,
            run_id: "run".into(),
            worker_id: "w".into(),
            test_id: "t".into(),
            test_key: "t".into(),
            retry: 0,
            attempt_id: "a".into(),
        };
        let invalid =
            serde_json::json!({"type":"logical","id":"bad","outcome":"unknown","scope":scope});
        for source in ["worker/mcdc.json", "test.mcdc.jsonl", "server/test.jsonl"] {
            let mut result = raw("t", 0, "passed", &[]);
            result.scope = Some(scope.clone());
            let mut entries = vec![EvidenceArchiveEntry {
                path: "manifest.json".into(),
                contents: serde_json::to_vec(
                    &serde_json::json!({"points":[],"decisions":[],"branches":[],"limitations":[]}),
                )
                .unwrap(),
            }];
            let path = if source.starts_with("server/") {
                entries.push(EvidenceArchiveEntry {
                    path: source.into(),
                    contents: serde_json::to_vec(&invalid).unwrap(),
                });
                "worker/mcdc.json"
            } else {
                result
                    .server
                    .push(serde_json::from_value(invalid.clone()).unwrap());
                source
            };
            entries.push(EvidenceArchiveEntry {
                path: path.into(),
                contents: format!("{}\n", serde_json::to_string(&result).unwrap()).into_bytes(),
            });
            let archive_path = archive(entries);
            let request = ArchiveReportRequest {
                archive_path: archive_path.clone(),
                run_id: "run".into(),
                generated_at: "time".into(),
                integrity: None,
                test_exit_code: ExitCodeInput::Missing,
                test_filter: None,
            };
            let error = archive_tests_and_mutants(&request).err();
            fs::remove_dir_all(archive_path.parent().unwrap()).unwrap();
            assert!(
                matches!(&error,Some(ReportError::InvalidServerRecord(message)) if message.contains("unknown")),
                "{source}: {error:?}"
            );
        }
    }

    /// A server's value record without its outcome, or a `mutants.json`
    /// that does not read, fails the archive's analysis, by what it is.
    #[test]
    fn an_archive_whose_server_values_or_mutants_do_not_read_is_refused() {
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: vec![],
            points: vec![point("s", 1)],
            branches: vec![],
            limitations: vec![],
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let analyze = |path: &str, contents: &[u8]| {
            let archive_path = archive(vec![
                EvidenceArchiveEntry {
                    path: "manifest.json".into(),
                    contents: serde_json::to_vec(&manifest).unwrap(),
                },
                EvidenceArchiveEntry {
                    path: "worker/mcdc.json".into(),
                    contents: serde_json::to_vec(&raw("t", 0, "passed", &["s"])).unwrap(),
                },
                EvidenceArchiveEntry {
                    path: path.into(),
                    contents: contents.to_vec(),
                },
            ]);
            let report = analyze_coverage_archive(&ArchiveReportRequest {
                archive_path: archive_path.clone(),
                run_id: "run".into(),
                generated_at: "time".into(),
                integrity: None,
                test_exit_code: ExitCodeInput::Missing,
                test_filter: None,
            });
            fs::remove_dir_all(archive_path.parent().unwrap()).unwrap();
            report.err()
        };
        let unvalued = analyze(
            "server/background/process-1-a1b2c3d4-0.jsonl",
            b"{\"type\":\"comparison\",\"id\":\"c\"}\n",
        );
        assert!(
            matches!(unvalued, Some(ReportError::InvalidServerRecord(_))),
            "{unvalued:?}"
        );
        let unread = analyze("mutants.json", b"not json");
        assert!(
            matches!(&unread, Some(ReportError::InvalidJson { path, .. }) if path == "mutants.json"),
            "{unread:?}"
        );
    }

    /// Releases before 4.24.0 named a decision in evidence by `meta`, the
    /// decision's whole description; later ones by `id`. A run either wrote
    /// still reads, as the same record.
    #[test]
    fn a_decision_reads_in_either_release_s_shape() {
        use serde_json::json;

        let meta = json!({
            "id": "d1", "file": "src/a.js", "line": 3, "column": 7,
            "source": "a && b", "conditions": ["a", "b"], "kind": "if"
        });
        let vector = json!({ "values": [true, false], "outcome": false });

        let current: ServerRecord = serde_json::from_value(
            json!({ "type": "decision", "id": "d1", "vector": vector, "timestampMs": 5 }),
        )
        .unwrap();
        let earlier: ServerRecord = serde_json::from_value(
            json!({ "type": "decision", "meta": meta, "vector": vector, "timestampMs": 5 }),
        )
        .unwrap();
        assert_eq!(earlier, current);
        assert_eq!(earlier.id.as_deref(), Some("d1"));
        // Written back, it takes the current shape.
        assert!(
            serde_json::to_value(&earlier)
                .unwrap()
                .get("meta")
                .is_none()
        );

        let both = serde_json::from_value::<ServerRecord>(
            json!({ "type": "decision", "id": "d1", "meta": meta, "vector": vector }),
        )
        .unwrap_err();
        assert!(both.to_string().contains("both `id` and `meta`"), "{both}");
        let unknown = serde_json::from_value::<ServerRecord>(
            json!({ "type": "decision", "id": "d1", "label": "x" }),
        )
        .unwrap_err();
        assert!(
            unknown.to_string().contains("unknown field `label`"),
            "{unknown}"
        );
        // A point record names no decision at all.
        let point: ServerRecord =
            serde_json::from_value(json!({ "type": "point", "id": "p1" })).unwrap();
        assert_eq!(point.id.as_deref(), Some("p1"));

        let snapshot = |value| serde_json::from_value::<DecisionSnapshot>(value);
        let current = snapshot(json!({ "id": "d1", "vectors": [vector] })).unwrap();
        assert_eq!(
            snapshot(json!({ "meta": meta, "vectors": [vector] })).unwrap(),
            current
        );
        assert_eq!(
            serde_json::to_value(&current).unwrap(),
            json!({ "id": "d1", "vectors": [vector] })
        );
        let both = snapshot(json!({ "id": "d1", "meta": meta, "vectors": [] })).unwrap_err();
        assert!(both.to_string().contains("both `id` and `meta`"), "{both}");
        let neither = snapshot(json!({ "vectors": [] })).unwrap_err();
        assert!(
            neither.to_string().contains("missing field `id`"),
            "{neither}"
        );
        let unknown = snapshot(json!({ "id": "d1", "vectors": [], "x": 1 })).unwrap_err();
        assert!(
            unknown.to_string().contains("unknown field `x`"),
            "{unknown}"
        );
    }
}
