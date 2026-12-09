//! One versioned view of a run, shared by every gate, export and report.
//!
//! A threshold check, a changed-line check, an LCOV export and an HTML report
//! all have to agree about what a run measured. Deriving that four times is how
//! a gate and a report come to disagree about the same run, so it is derived
//! once, here, from the same core that produced the run's own summary.
//!
//! The view keeps applicability separate from the numbers. A percentage cannot
//! distinguish "nothing was uncovered" from "nothing was measured", and a gate
//! that treats those alike reports success for a run that proved nothing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::coverage_analysis::CoverageSummary;
use crate::coverage_report::{CoverageView, coverage_summaries_by_file};

pub const RUN_VIEW_SCHEMA_VERSION: u32 = 1;

/// The structural metrics a floor can be set on.
///
/// Assertion assessment is deliberately absent. It answers a different
/// question -- whether a test checks what it executes -- and its own check
/// already carries the freshness and acknowledgement rules that answer costs.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Metric {
    Lines,
    Statements,
    Functions,
    Branches,
    Mcdc,
}

impl Metric {
    pub const ALL: [Metric; 5] = [
        Metric::Lines,
        Metric::Statements,
        Metric::Functions,
        Metric::Branches,
        Metric::Mcdc,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Metric::Lines => "lines",
            Metric::Statements => "statements",
            Metric::Functions => "functions",
            Metric::Branches => "branches",
            Metric::Mcdc => "mcdc",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Metric::ALL
            .into_iter()
            .find(|metric| metric.name() == value.to_ascii_lowercase())
    }

    /// The flag that sets this metric's floor, for error messages that tell the
    /// reader what to change.
    pub fn flag(self) -> &'static str {
        match self {
            Metric::Lines => "--min-lines",
            Metric::Statements => "--min-statements",
            Metric::Functions => "--min-functions",
            Metric::Branches => "--min-branches",
            Metric::Mcdc => "--min-mcdc",
        }
    }
}

/// Whether a metric can be judged at all, before any number is compared.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Applicability {
    /// Measured exactly. Only this state can pass or fail a floor.
    Measured,
    /// Nothing eligible. Zero of zero is not a hundred percent, and a floor on
    /// it is a policy decision the author has to make rather than one this
    /// tool should make quietly.
    NotApplicable,
    /// The run declined some obligations, so a floor cannot be judged without
    /// deciding what the unmeasured ones would have been. A measurement gap is
    /// not a coverage gap, and reporting one as the other is a wrong number.
    Incomplete { unmeasured: usize },
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricView {
    pub metric: Metric,
    pub covered: usize,
    pub eligible: usize,
    #[serde(flatten)]
    pub applicability: Applicability,
}

impl MetricView {
    /// Covered and eligible, in that order.
    pub fn counts(&self) -> (usize, usize) {
        (self.covered, self.eligible)
    }

    /// Exact comparison against a floor in parts per million of a percentage.
    ///
    /// The counts are compared directly, never a formatted percentage: a run
    /// that displays `100.00%` with one line of ten thousand uncovered must
    /// fail a 100% requirement, and a float percentage cannot promise that.
    pub fn meets(&self, floor_ppm: u64) -> bool {
        u128::from(self.covered as u64) * 1_000_000
            >= u128::from(floor_ppm) * u128::from(self.eligible as u64)
    }

    /// For display only. Never compare this.
    pub fn percentage(&self) -> Option<f64> {
        (self.eligible > 0).then(|| self.covered as f64 * 100.0 / self.eligible as f64)
    }
}

fn metric_counts(summary: &CoverageSummary, metric: Metric) -> (usize, usize) {
    match metric {
        Metric::Lines => (summary.lines.covered, summary.lines.total),
        Metric::Statements => (summary.statements.covered, summary.statements.total),
        Metric::Functions => (summary.functions.covered, summary.functions.total),
        Metric::Branches => (summary.branches.covered, summary.branches.total),
        Metric::Mcdc => (summary.covered_conditions, summary.conditions),
    }
}

/// A file named as a test, in any language's way: `cart.test.js`,
/// `cart.spec.ts`, `test_cart.py`, `cart_test.go`, `cart_spec.rb`.
fn named_as_test(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
        .split(['_', '.', '-'])
        .any(|part| part == "test" || part == "spec")
}

fn metrics_of(summary: &CoverageSummary) -> Vec<MetricView> {
    let unmeasured = summary.unmeasured_obligations.unwrap_or(0);
    Metric::ALL
        .into_iter()
        .map(|metric| {
            let (covered, eligible) = metric_counts(summary, metric);
            let applicability = if eligible == 0 {
                Applicability::NotApplicable
            } else if unmeasured > 0 {
                Applicability::Incomplete { unmeasured }
            } else {
                Applicability::Measured
            };
            MetricView {
                metric,
                covered,
                eligible,
                applicability,
            }
        })
        .collect()
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
    pub line: usize,
    pub column: usize,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionRecord {
    pub line: usize,
    pub name: String,
    pub covered: bool,
}

/// One alternative of one branch, in the shape every export format wants:
/// which decision it belongs to and whether it was taken.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchRecord {
    pub line: usize,
    pub block: usize,
    pub index: usize,
    pub taken: bool,
}

/// A statement or a function as the frontend recorded it: where it starts,
/// in the frontend's own column convention, and the source it spans, which
/// places its end exactly once it is found in the file.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointSite {
    pub function: bool,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub name: Option<String>,
    pub covered: bool,
}

/// A branch as the frontend recorded it, with each alternative's outcome.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchSite {
    pub kind: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub taken: Vec<bool>,
}

/// One condition of a decision: where the decision is, which of its
/// conditions this is, and whether its independent effect was shown.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionRecord {
    pub line: usize,
    pub column: usize,
    pub index: usize,
    pub covered: bool,
    pub source: String,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub file: String,
    pub metrics: Vec<MetricView>,
    /// Every line the language adapter decided was executable, in source
    /// order. A changed-line check intersects a patch with this rather than
    /// parsing syntax of its own: the adapter already knows which lines are
    /// comments, blanks or declarations.
    pub measured_lines: Vec<usize>,
    /// Measured lines no selected test reached, in source order.
    pub uncovered_lines: Vec<usize>,
    pub missing_branches: Vec<Location>,
    pub missing_conditions: Vec<Location>,
    pub functions: Vec<FunctionRecord>,
    pub branches: Vec<BranchRecord>,
    /// Every condition of every decision, for an export that names them.
    /// The JSON view gives `missing_conditions`, and a decision's own query
    /// the rest.
    #[serde(skip)]
    pub conditions: Vec<ConditionRecord>,
    /// Every statement and function where the frontend recorded it, with the
    /// source it spans, for an export that places each one by its range.
    #[serde(skip)]
    pub points: Vec<PointSite>,
    /// Every branch where the frontend recorded it, with the source it spans
    /// and whether each of its alternatives was taken.
    #[serde(skip)]
    pub branch_sites: Vec<BranchSite>,
}

impl FileView {
    pub fn metric(&self, metric: Metric) -> &MetricView {
        self.metrics
            .iter()
            .find(|view| view.metric == metric)
            .expect("a file view counts every metric")
    }

    /// Every measured line paired with whether a selected test reached it.
    ///
    /// Derived rather than stored, so a line can never appear covered here and
    /// uncovered in the counts beside it.
    pub fn line_hits(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        self.measured_lines
            .iter()
            .map(|line| (*line, self.uncovered_lines.binary_search(line).is_err()))
    }
}

/// Why a run cannot be gated at all, regardless of its numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocker {
    pub reason: String,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    pub schema_version: u32,
    pub run: String,
    pub generated_at: String,
    /// The wrapped test command's own result. A report from a failed suite can
    /// still be useful, but it must never turn a CI run green.
    pub suite_passed: bool,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
    pub complete: bool,
    pub limitations: Vec<String>,
    pub totals: Vec<MetricView>,
    pub files: Vec<FileView>,
    /// Directories the run discovered product source in, paired with the
    /// extensions it measured there.
    ///
    /// A changed file the run never measured is only worth reporting when it
    /// is the kind of file this project measures. Without this, every changed
    /// README, lockfile and test would be announced as an unmeasured gap, and
    /// a list that is mostly noise stops being read.
    pub source_neighbourhoods: BTreeSet<(String, String)>,
    /// The coverage kinds the run left out (`--metric`), by the names
    /// `--metric` takes: nothing was measured there, and an export leaves
    /// them out where its format allows. Never stored: the CLI sets it from
    /// the run's record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_measured: Vec<String>,
    /// Obligations the frontend declined to measure, of every kind: each
    /// metric with any eligible reads `Incomplete` with them. A view of a
    /// change's lines can hold declined obligations and nothing eligible,
    /// which its gate must not pass (`check_changed`). Never stored.
    #[serde(skip)]
    pub unmeasured: usize,
}

impl RunView {
    /// Every metric has a total: one with nothing eligible is not applicable.
    pub fn metric(&self, metric: Metric) -> &MetricView {
        self.totals
            .iter()
            .find(|view| view.metric == metric)
            .expect("a run view totals every metric")
    }

    pub fn file(&self, path: &str) -> Option<&FileView> {
        self.files.iter().find(|file| file.file == path)
    }

    /// Whether the adapter treated this line as executable at all.
    pub fn measured_line(&self, path: &str, line: usize) -> bool {
        self.file(path)
            .is_some_and(|file| file.measured_lines.binary_search(&line).is_ok())
    }

    /// Whether this path looks like product source for this project: a file
    /// sitting where the run found measured source, with an extension it
    /// measured there. True for a file added beside existing source, false for
    /// a document, a lockfile or a test living somewhere nothing is measured,
    /// and false for a test named as one beside the source it tests.
    pub fn looks_like_source(&self, path: &str) -> bool {
        !named_as_test(path)
            && neighbourhood(path).is_some_and(|key| self.source_neighbourhoods.contains(&key))
    }

    /// Everything that makes this run unusable as evidence for a gate.
    pub fn blockers(&self) -> Vec<Blocker> {
        let mut blockers = Vec::new();
        if !self.suite_passed {
            blockers.push(Blocker {
                reason: "the wrapped test command did not pass; a gate over a failed suite cannot report success".into(),
            });
        }
        if self.stale {
            let detail = if self.stale_reasons.is_empty() {
                "the run no longer matches the current checkout".to_owned()
            } else {
                format!(
                    "the run no longer matches the current checkout: {}",
                    self.stale_reasons.join(", ")
                )
            };
            blockers.push(Blocker { reason: detail });
        }
        blockers
    }
}

/// A path's directory and extension, the pair that decides whether a file
/// belongs to the same measured population as its neighbours.
fn neighbourhood(path: &str) -> Option<(String, String)> {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    let (_, extension) = name.rsplit_once('.')?;
    Some((directory.to_owned(), extension.to_owned()))
}

/// Build the shared view from a run's coverage view.
fn empty_file(file: &str) -> FileView {
    FileView {
        file: file.to_owned(),
        metrics: Vec::new(),
        measured_lines: Vec::new(),
        uncovered_lines: Vec::new(),
        missing_branches: Vec::new(),
        missing_conditions: Vec::new(),
        functions: Vec::new(),
        branches: Vec::new(),
        conditions: Vec::new(),
        points: Vec::new(),
        branch_sites: Vec::new(),
    }
}

pub fn build(
    run: &str,
    generated_at: &str,
    view: &CoverageView,
    suite_passed: bool,
    stale: bool,
    stale_reasons: Vec<String>,
) -> RunView {
    let mut files = BTreeMap::<String, FileView>::new();
    for line in &view.lines {
        let file = files
            .entry(line.file.clone())
            .or_insert_with(|| empty_file(&line.file));
        file.measured_lines
            .extend(line.measured.then_some(line.line));
        if line.measured && !line.covered {
            file.uncovered_lines.push(line.line);
        }
    }
    for (block, branch) in view.branches.iter().enumerate() {
        let entry = files
            .entry(branch.meta.file.clone())
            .or_insert_with(|| empty_file(&branch.meta.file));
        entry.branch_sites.push(BranchSite {
            kind: branch.meta.kind.clone(),
            line: branch.meta.line,
            column: branch.meta.column,
            source: branch.meta.source.clone(),
            taken: branch
                .alternatives
                .iter()
                .map(|alternative| alternative.covered)
                .collect(),
        });
        for (index, alternative) in branch.alternatives.iter().enumerate() {
            if !alternative.covered {
                entry.missing_branches.push(Location {
                    line: branch.meta.line,
                    column: branch.meta.column,
                });
            }
            entry.branches.push(BranchRecord {
                line: branch.meta.line,
                block,
                index,
                taken: alternative.covered,
            });
        }
    }
    for point in &view.points {
        // A view folds every point, declined ones too, into its lines, so
        // the point's file is already here; a view of some lines keeps a
        // point with the line it is on.
        let file = files
            .get_mut(&point.meta.file)
            .expect("a view's lines hold every point's file");
        let function = point.meta.kind == crate::coverage_analysis::PointKind::Function;
        file.points.push(PointSite {
            function,
            line: point.meta.line,
            column: point.meta.column,
            source: point.meta.source.clone(),
            name: point.meta.label.clone(),
            covered: point.covered,
        });
        if !function {
            continue;
        }
        file.functions.push(FunctionRecord {
            line: point.meta.line,
            name: point
                .meta
                .label
                .clone()
                .unwrap_or_else(|| format!("{}:{}", point.meta.line, point.meta.column)),
            covered: point.covered,
        });
    }
    for decision in &view.decisions {
        let entry = files
            .entry(decision.meta.file.clone())
            .or_insert_with(|| empty_file(&decision.meta.file));
        for _ in decision.conditions.iter().filter(|c| !c.covered) {
            entry.missing_conditions.push(Location {
                line: decision.meta.line,
                column: decision.meta.column,
            });
        }
        for condition in &decision.conditions {
            entry.conditions.push(ConditionRecord {
                line: decision.meta.line,
                column: decision.meta.column,
                index: condition.index,
                covered: condition.covered,
                source: condition.source.clone(),
            });
        }
    }
    // The view was summarised whole when it was analysed.
    let mut summaries =
        coverage_summaries_by_file(view).expect("an analysed view summarises by file");
    let mut built = Vec::new();
    for (path, mut file) in files {
        file.metrics = metrics_of(
            &summaries
                .remove(path.as_str())
                .expect("every file of the view has its items"),
        );
        file.measured_lines.sort_unstable();
        file.measured_lines.dedup();
        file.uncovered_lines.sort_unstable();
        file.uncovered_lines.dedup();
        file.missing_branches.sort_by_key(|at| (at.line, at.column));
        file.missing_conditions
            .sort_by_key(|at| (at.line, at.column));
        file.functions
            .sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
        file.branches
            .sort_by_key(|record| (record.line, record.block, record.index));
        file.conditions
            .sort_by_key(|record| (record.line, record.column, record.index));
        file.points.sort_by(|a, b| {
            (a.line, a.column, a.function, &a.source)
                .cmp(&(b.line, b.column, b.function, &b.source))
        });
        file.branch_sites
            .sort_by(|a, b| (a.line, a.column, &a.kind).cmp(&(b.line, b.column, &b.kind)));
        built.push(file);
    }
    let source_neighbourhoods = built
        .iter()
        .filter_map(|file| neighbourhood(&file.file))
        .collect::<BTreeSet<_>>();
    RunView {
        not_measured: Vec::new(),
        unmeasured: view.summary.unmeasured_obligations.unwrap_or(0),
        schema_version: RUN_VIEW_SCHEMA_VERSION,
        run: run.to_owned(),
        generated_at: generated_at.to_owned(),
        suite_passed,
        stale,
        stale_reasons,
        complete: view.summary.coverage_complete,
        limitations: view
            .limitations
            .iter()
            .map(|limitation| limitation.to_string())
            .collect(),
        totals: metrics_of(&view.summary),
        files: built,
        source_neighbourhoods,
    }
}

/// A percentage floor, held in parts per million so a fractional target is
/// compared exactly rather than through a float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Floor {
    pub metric: Metric,
    pub ppm: u64,
}

/// Parse a percentage into parts per million, rejecting anything that is not a
/// plain number between 0 and 100.
pub fn parse_percentage(value: &str) -> Result<u64, String> {
    let text = value.trim();
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (text, ""),
    };
    if whole.is_empty() && fraction.is_empty() {
        return Err(format!("{value:?} is not a percentage"));
    }
    if !whole.chars().all(|c| c.is_ascii_digit())
        || !fraction.chars().all(|c| c.is_ascii_digit())
        || fraction.len() > 4
    {
        return Err(format!(
            "{value:?} is not a percentage between 0 and 100 with at most four decimal places"
        ));
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole
            .parse()
            .map_err(|_| format!("{value:?} is too large"))?
    };
    let scaled: u64 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<4}")
            .parse()
            .expect("at most four digits, checked above, are a number")
    };
    let ppm = whole
        .checked_mul(10_000)
        .and_then(|whole| whole.checked_add(scaled))
        .ok_or_else(|| format!("{value:?} is too large"))?;
    (ppm <= 1_000_000)
        .then_some(ppm)
        .ok_or_else(|| format!("{value:?} is above 100"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Violation {
    /// Absent for a run-wide floor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub metric: Metric,
    pub covered: usize,
    pub eligible: usize,
    pub floor_ppm: u64,
    pub uncovered_lines: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "result")]
pub enum Outcome {
    Pass,
    Fail {
        violations: Vec<Violation>,
    },
    /// The request or the evidence cannot answer the question asked. Never a
    /// pass, and never reported as a policy failure either.
    Error {
        reasons: Vec<String>,
    },
}

impl Outcome {
    pub fn exit_code(&self) -> u8 {
        match self {
            Outcome::Pass => 0,
            Outcome::Fail { .. } => 1,
            Outcome::Error { .. } => 2,
        }
    }
}

/// Judge a run against percentage floors.
///
/// Insufficient evidence is an error, never a pass: an unsupported metric, an
/// empty scope, a partial measurement, a failed suite or a stale run all leave
/// the question unanswered, and answering it anyway is how a gate goes green
/// over a suite that never ran.
pub fn check(view: &RunView, floors: &[Floor], per_file: bool) -> Outcome {
    judge(view, view, floors, per_file)
}

/// Judge the lines a change touched against percentage floors: `changed` is
/// the run's view kept to them, `whole` the run's.
///
/// A kind with nothing on the changed lines has no obligation there, so its
/// floor is not applied, as a file with nothing eligible is not judged
/// `--per-file`: a change to comments passes. A kind with nothing in the
/// whole run is still an error, as `check` says it is: the floor names
/// something this run cannot measure, whatever changed. Declined obligations
/// on the changed lines leave the floor unjudged, as they do a run's.
pub fn check_changed(
    changed: &RunView,
    whole: &RunView,
    floors: &[Floor],
    per_file: bool,
) -> Outcome {
    judge(changed, whole, floors, per_file)
}

fn judge(view: &RunView, whole: &RunView, floors: &[Floor], per_file: bool) -> Outcome {
    let mut reasons = view
        .blockers()
        .into_iter()
        .map(|blocker| blocker.reason)
        .collect::<Vec<_>>();
    if floors.is_empty() {
        reasons.push("no floor requested; give at least one --min-<metric>".into());
    }
    for floor in floors {
        if whole.metric(floor.metric).applicability == Applicability::NotApplicable {
            reasons.push(format!(
                "{} has nothing eligible in this run, which is not the same as complete; remove {} or widen the scope",
                floor.metric.name(),
                floor.metric.flag()
            ));
            continue;
        }
        // Declined obligations with nothing eligible beside them happen only
        // on a change's lines: the whole run has them among what it counts.
        let unmeasured = match view.metric(floor.metric).applicability {
            Applicability::Incomplete { unmeasured } => unmeasured,
            _ => view.unmeasured,
        };
        if unmeasured > 0 {
            reasons.push(format!(
                "{} left {unmeasured} obligation(s) unmeasured, so {} cannot be judged exactly",
                floor.metric.name(),
                floor.metric.flag()
            ));
        }
    }
    if !reasons.is_empty() {
        return Outcome::Error { reasons };
    }

    // At least one floor: none is an error above.
    let mut violations = Vec::new();
    floors.iter().for_each(|floor| {
        let metric = view.metric(floor.metric);
        if !metric.meets(floor.ppm) {
            violations.push(Violation {
                file: None,
                metric: floor.metric,
                covered: metric.covered,
                eligible: metric.eligible,
                floor_ppm: floor.ppm,
                uncovered_lines: Vec::new(),
            });
        }
        if !per_file {
            return;
        }
        for file in &view.files {
            let counts = file.metric(floor.metric);
            // A file with nothing eligible for this metric is not a hundred
            // percent and not a violation either; it simply has no obligation.
            if counts.eligible == 0 || counts.meets(floor.ppm) {
                continue;
            }
            violations.push(Violation {
                file: Some(file.file.clone()),
                metric: floor.metric,
                covered: counts.covered,
                eligible: counts.eligible,
                floor_ppm: floor.ppm,
                uncovered_lines: file.uncovered_lines.clone(),
            });
        }
    });
    if violations.is_empty() {
        Outcome::Pass
    } else {
        Outcome::Fail { violations }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with no extension has no neighbourhood of measured files.
    #[test]
    fn a_name_without_an_extension_has_no_neighbourhood() {
        assert_eq!(neighbourhood("Makefile"), None);
        assert_eq!(
            neighbourhood("src/a.js"),
            Some(("src".to_owned(), "js".to_owned()))
        );
    }

    fn metric(covered: usize, eligible: usize) -> MetricView {
        MetricView {
            metric: Metric::Lines,
            covered,
            eligible,
            applicability: if eligible == 0 {
                Applicability::NotApplicable
            } else {
                Applicability::Measured
            },
        }
    }

    /// A view of these totals, every metric it leaves out not applicable.
    fn view(mut totals: Vec<MetricView>, files: Vec<FileView>) -> RunView {
        for metric in Metric::ALL {
            if !totals.iter().any(|total| total.metric == metric) {
                totals.push(MetricView {
                    metric,
                    covered: 0,
                    eligible: 0,
                    applicability: Applicability::NotApplicable,
                });
            }
        }
        RunView {
            not_measured: Vec::new(),
            unmeasured: 0,
            schema_version: RUN_VIEW_SCHEMA_VERSION,
            run: "run_1".into(),
            generated_at: "now".into(),
            suite_passed: true,
            stale: false,
            stale_reasons: Vec::new(),
            complete: true,
            limitations: Vec::new(),
            totals,
            files,
            source_neighbourhoods: BTreeSet::new(),
        }
    }

    #[test]
    fn a_floor_is_compared_against_counts_and_never_a_rounded_percentage() {
        // 9_999 of 10_000 displays as 100.00%. A gate that reads the display
        // passes a run with an uncovered line, which is the whole reason this
        // compares the counts instead.
        let almost = metric(9_999, 10_000);
        assert_eq!(format!("{:.2}", almost.percentage().unwrap()), "99.99");
        assert!(!almost.meets(1_000_000));
        assert!(almost.meets(999_000));
        assert!(metric(10_000, 10_000).meets(1_000_000));

        // And a fractional floor is exact in both directions.
        assert!(metric(995, 1_000).meets(parse_percentage("99.5").unwrap()));
        assert!(!metric(994, 1_000).meets(parse_percentage("99.5").unwrap()));
    }

    #[test]
    fn nothing_eligible_is_not_complete_coverage() {
        // Zero of zero satisfies every floor arithmetically, so applicability
        // has to be decided before the comparison, not by it.
        let empty = metric(0, 0);
        assert!(empty.meets(1_000_000));
        assert_eq!(empty.applicability, Applicability::NotApplicable);
        let outcome = check(
            &view(vec![empty], Vec::new()),
            &[Floor {
                metric: Metric::Lines,
                ppm: 1_000_000,
            }],
            false,
        );
        assert!(matches!(outcome, Outcome::Error { .. }), "{outcome:?}");
        assert_eq!(outcome.exit_code(), 2);
    }

    #[test]
    fn evidence_that_cannot_answer_the_question_never_passes() {
        let floors = [Floor {
            metric: Metric::Lines,
            ppm: 500_000,
        }];
        // Fully covered, but the suite failed: a gate over a failed suite must
        // not report success however good the numbers look.
        let mut failed = view(vec![metric(10, 10)], Vec::new());
        failed.suite_passed = false;
        assert_eq!(check(&failed, &floors, false).exit_code(), 2);

        // Fully covered, but the run no longer matches the checkout.
        let mut stale = view(vec![metric(10, 10)], Vec::new());
        stale.stale = true;
        stale.stale_reasons = vec!["instrumented source changed".into()];
        let outcome = check(&stale, &floors, false);
        assert_eq!(outcome.exit_code(), 2);
        let Outcome::Error { reasons } = outcome else {
            panic!("expected an error");
        };
        assert!(
            reasons[0].contains("instrumented source changed"),
            "{reasons:?}"
        );

        // A partial measurement cannot be judged exactly either.
        let mut partial = view(vec![metric(10, 10)], Vec::new());
        partial.totals[0].applicability = Applicability::Incomplete { unmeasured: 3 };
        assert_eq!(check(&partial, &floors, false).exit_code(), 2);

        // A metric this adapter never records is a request error, not a pass.
        assert_eq!(
            check(
                &view(vec![metric(10, 10)], Vec::new()),
                &[Floor {
                    metric: Metric::Mcdc,
                    ppm: 500_000
                }],
                false
            )
            .exit_code(),
            2
        );
    }

    #[test]
    fn every_violation_is_reported_with_the_counts_behind_it() {
        // One message per failing rule, each carrying its own numerator and
        // denominator, so a reader can act without rerunning anything.
        let files = vec![
            FileView {
                file: "src/a.ts".into(),
                metrics: vec![MetricView {
                    metric: Metric::Lines,
                    covered: 1,
                    eligible: 4,
                    applicability: Applicability::Measured,
                }],
                measured_lines: vec![1, 2, 3, 4],
                uncovered_lines: vec![2, 3, 4],
                missing_branches: Vec::new(),
                missing_conditions: Vec::new(),
                functions: Vec::new(),
                branches: Vec::new(),
                conditions: Vec::new(),
                points: Vec::new(),
                branch_sites: Vec::new(),
            },
            FileView {
                file: "src/b.ts".into(),
                metrics: vec![MetricView {
                    metric: Metric::Lines,
                    covered: 6,
                    eligible: 6,
                    applicability: Applicability::Measured,
                }],
                measured_lines: vec![1, 2, 3, 4, 5, 6],
                uncovered_lines: Vec::new(),
                missing_branches: Vec::new(),
                missing_conditions: Vec::new(),
                functions: Vec::new(),
                branches: Vec::new(),
                conditions: Vec::new(),
                points: Vec::new(),
                branch_sites: Vec::new(),
            },
        ];
        let outcome = check(
            &view(vec![metric(7, 10)], files),
            &[Floor {
                metric: Metric::Lines,
                ppm: 900_000,
            }],
            true,
        );
        let Outcome::Fail { violations } = outcome else {
            panic!("expected a policy failure");
        };
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert_eq!(violations[0].file, None);
        assert_eq!((violations[0].covered, violations[0].eligible), (7, 10));
        assert_eq!(violations[1].file.as_deref(), Some("src/a.ts"));
        assert_eq!(violations[1].uncovered_lines, [2, 3, 4]);
    }

    /// A declined line is neither measured nor uncovered, and leaves every
    /// total it would count in incomplete; a function and a branch are filed
    /// under their file.
    #[test]
    fn a_declined_line_leaves_the_totals_incomplete() {
        let coverage = small_coverage(Vec::new());
        let built = build("run_1", "now", &coverage, true, false, Vec::new());
        let file = built.file("src/a.js").unwrap();
        assert_eq!(file.measured_lines, [1, 2]);
        assert_eq!(file.uncovered_lines, [2]);
        assert_eq!(file.functions.len(), 1);
        assert_eq!(file.functions[0].name, "total");
        assert_eq!(
            file.branches
                .iter()
                .map(|branch| branch.taken)
                .collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(file.missing_branches.len(), 1);
        assert_eq!(
            built.metric(Metric::Lines).applicability,
            Applicability::Incomplete { unmeasured: 1 }
        );
    }

    /// A branch, function or decision whose file has no line of its own
    /// still gets that file, and a view of nothing builds no file.
    #[test]
    fn a_record_in_a_file_with_no_line_still_has_its_file() {
        let mut coverage = small_coverage(vec![crate::coverage_report::DecisionMeta {
            id: "d".into(),
            file: "src/a.js".into(),
            line: 1,
            column: 1,
            source: "x".into(),
            conditions: vec!["x".into()],
            kind: "if".into(),
        }]);
        coverage.lines.clear();
        // The decision's outcome is a branch of its own.
        assert_eq!(coverage.branches.len(), 2);
        coverage
            .branches
            .iter_mut()
            .for_each(|branch| branch.alternatives.clear());
        coverage.decisions[0].conditions.clear();
        let built = build("run_1", "now", &coverage, true, false, Vec::new());
        let file = built.file("src/a.js").unwrap();
        assert!(file.measured_lines.is_empty() && file.branches.is_empty());
        assert!(file.conditions.is_empty() && file.missing_conditions.is_empty());
        assert_eq!(file.functions.len(), 1);

        // A decision alone, too.
        coverage.points.clear();
        coverage.branches.clear();
        let built = build("run_1", "now", &coverage, true, false, Vec::new());
        assert!(built.file("src/a.js").is_some());

        coverage.decisions.clear();
        let built = build("run_1", "now", &coverage, true, false, Vec::new());
        assert!(built.files.is_empty());
        // Totals that pass, judged per file over no file, find nothing more.
        let floors = [Floor {
            metric: Metric::Lines,
            ppm: 1_000_000,
        }];
        assert_eq!(
            check(&view(vec![metric(1, 1)], Vec::new()), &floors, true).exit_code(),
            0
        );
    }

    /// A run of one test over one file: a function, three statements (one of
    /// them declined), a branch and these decisions.
    fn small_coverage(
        decisions: Vec<crate::coverage_report::DecisionMeta>,
    ) -> crate::coverage_report::CoverageView {
        use crate::coverage_analysis::PointKind;
        use crate::coverage_report::{
            BranchAlternativeMeta, BranchMeta, CoverageManifest, PointMeta, RawTestResult,
            RuntimeSnapshot, TestProvenance, create_coverage_view,
        };
        let point = |id: &str, kind, line, label: Option<&str>| PointMeta {
            id: id.into(),
            kind,
            file: "src/a.js".into(),
            line,
            column: 1,
            source: "x".into(),
            label: label.map(Into::into),
        };
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: vec!["declined".into()],
            decisions,
            points: vec![
                point("f", PointKind::Function, 1, Some("total")),
                point("ran", PointKind::Statement, 1, None),
                point("missed", PointKind::Statement, 2, None),
                point("declined", PointKind::Statement, 3, None),
            ],
            branches: vec![BranchMeta {
                id: "b".into(),
                kind: "if".into(),
                file: "src/a.js".into(),
                line: 1,
                column: 1,
                source: "if (x)".into(),
                alternatives: vec![
                    BranchAlternativeMeta {
                        id: "then".into(),
                        label: "then".into(),
                    },
                    BranchAlternativeMeta {
                        id: "else".into(),
                        label: "else".into(),
                    },
                ],
            }],
            limitations: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let raw = RawTestResult {
            duration_ms: None,
            span: None,
            test_id: Some("t".into()),
            scope: None,
            test: "t".into(),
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
            phases: Vec::new(),
            runtime: vec![RuntimeSnapshot {
                decisions: Vec::new(),
                hits: vec!["f".into(), "ran".into(), "then".into()],
                events: Vec::new(),
                logicals: Vec::new(),
                ..Default::default()
            }],
            browser: Vec::new(),
            server: Vec::new(),
        };
        create_coverage_view(&manifest, &[raw], "now").unwrap()
    }

    /// A view of a change's lines counts what starts on them, a decision by
    /// any line of its condition, declined obligations among them as
    /// unmeasured; its gate judges a kind only where the change has some,
    /// and never one the whole run has none of.
    #[test]
    fn a_view_of_a_change_counts_and_judges_only_what_is_on_it() {
        use crate::coverage_analysis::PointKind;
        use crate::coverage_report::{
            BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
            create_coverage_view,
        };
        let mut whole = small_coverage(Vec::new());
        // A run of these, every one declined: a statement, a decision whose
        // condition is on lines 4 and 5, and a branch.
        let declined = create_coverage_view(
            &CoverageManifest {
                metrics: None,
                unmeasured: vec!["s".into(), "d".into(), "b:a".into()],
                decisions: vec![DecisionMeta {
                    id: "d".into(),
                    file: "src/a.js".into(),
                    line: 4,
                    column: 1,
                    source: "a &&\n b".into(),
                    conditions: vec!["a".into(), "b".into()],
                    kind: "if".into(),
                }],
                points: vec![PointMeta {
                    id: "s".into(),
                    kind: PointKind::Statement,
                    file: "src/a.js".into(),
                    line: 6,
                    column: 1,
                    source: "x".into(),
                    label: None,
                }],
                branches: vec![BranchMeta {
                    id: "b".into(),
                    kind: "if".into(),
                    file: "src/a.js".into(),
                    line: 7,
                    column: 1,
                    source: "y".into(),
                    alternatives: vec![BranchAlternativeMeta {
                        id: "b:a".into(),
                        label: "then".into(),
                    }],
                }],
                limitations: Vec::new(),
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: Default::default(),
            },
            &[],
            "now",
        )
        .unwrap();
        whole.unmeasured_sites.extend(declined.unmeasured_sites);
        assert_eq!(
            whole.unmeasured_sites.len(),
            4,
            "{:?}",
            whole.unmeasured_sites
        );
        let full = build("run", "now", &whole, true, false, Vec::new());
        let on = |lines: &[usize]| {
            let diff = crate::change_diff::ChangeDiff {
                changed: BTreeMap::from([(
                    "src/a.js".to_owned(),
                    lines.iter().map(|line| *line as u32).collect(),
                )]),
                ..crate::change_diff::ChangeDiff::default()
            };
            build(
                "run",
                "now",
                &whole.on_lines(|file, line, decision| diff.holds(file, line, decision)),
                true,
                false,
                Vec::new(),
            )
        };
        let floor = |metric| Floor {
            metric,
            ppm: 1_000_000,
        };

        // Line 2: a statement no test ran, and nothing else.
        let two = on(&[2]);
        assert_eq!(two.metric(Metric::Statements).counts(), (0, 1));
        assert_eq!(two.metric(Metric::Functions).counts(), (0, 0));
        assert_eq!(two.unmeasured, 0);
        let Outcome::Fail { violations } = check_changed(
            &two,
            &full,
            &[floor(Metric::Statements), floor(Metric::Functions)],
            true,
        ) else {
            panic!("a statement no test ran fails its floor");
        };
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations.iter().all(|v| v.metric == Metric::Statements));

        // Line 5 holds part of the declined decision's condition, and line
        // 3 a declined statement: nothing eligible, and the floor unjudged.
        for lines in [&[5][..], &[3], &[6], &[7]] {
            let declined = on(lines);
            assert_eq!(declined.unmeasured, 1, "{lines:?}");
            let Outcome::Error { reasons } =
                check_changed(&declined, &full, &[floor(Metric::Lines)], false)
            else {
                panic!("{lines:?}: a declined obligation on a change passed");
            };
            assert!(
                reasons[0].contains("left 1 obligation(s) unmeasured"),
                "{reasons:?}"
            );
        }
        // Line 9 has nothing: no floor applies there, but one on a kind the
        // whole run has none of is still refused.
        assert_eq!(
            check_changed(&on(&[9]), &full, &[floor(Metric::Lines)], false),
            Outcome::Pass
        );
        let Outcome::Error { reasons } =
            check_changed(&on(&[9]), &full, &[floor(Metric::Mcdc)], false)
        else {
            panic!("a floor on a kind the run has none of was judged");
        };
        assert!(
            reasons[0].contains("nothing eligible in this run"),
            "{reasons:?}"
        );
    }

    #[test]
    fn a_stale_run_with_no_reason_given_still_says_why_it_blocks() {
        let mut stale = view(vec![metric(10, 10)], Vec::new());
        stale.stale = true;
        assert_eq!(
            stale
                .blockers()
                .into_iter()
                .map(|blocker| blocker.reason)
                .collect::<Vec<_>>(),
            ["the run no longer matches the current checkout"]
        );
    }

    #[test]
    fn a_percentage_with_no_whole_part_is_read_and_a_bad_fraction_refused() {
        assert_eq!(parse_percentage(".5").unwrap(), 5_000);
        for refused in [".", "1.x"] {
            assert!(parse_percentage(refused).is_err(), "{refused} was accepted");
        }
    }

    #[test]
    fn a_percentage_is_read_exactly_or_refused() {
        assert_eq!(parse_percentage("90").unwrap(), 900_000);
        assert_eq!(parse_percentage("99.5").unwrap(), 995_000);
        assert_eq!(parse_percentage("100").unwrap(), 1_000_000);
        assert_eq!(parse_percentage("0").unwrap(), 0);
        assert_eq!(parse_percentage(" 87.6543 ").unwrap(), 876_543);
        // A whole part too large to scale is too large, not some other number.
        assert_eq!(
            parse_percentage("18446744073709551615").unwrap_err(),
            "\"18446744073709551615\" is too large"
        );
        for refused in ["101", "-1", "abc", "", "1e2", "50.123456", "100.0001"] {
            assert!(parse_percentage(refused).is_err(), "{refused} was accepted");
        }
    }
}
