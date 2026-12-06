//! Which coverage kinds a run measures: `supercov --metric <kind> -- ...`,
//! repeated, in the vocabulary the queries' `--metric` reads. Without the
//! flag a run measures every kind, as it always has. Lines, statements and
//! functions are always measured: every test's attribution and every
//! feature's reach are read from them. MC/DC brings the branch outcomes its
//! decisions record.

use std::sync::atomic::{AtomicU8, Ordering};

/// A kind a run can leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Branches,
    Mcdc,
}

impl Metric {
    /// The name the flag and the queries use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Branches => "branches",
            Self::Mcdc => "mcdc",
        }
    }

    /// How a run's summary names it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Branches => "branches",
            Self::Mcdc => "MC/DC",
        }
    }
}

/// The kinds a run measures beyond lines, statements and functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricSet {
    pub branches: bool,
    pub mcdc: bool,
}

/// The names `--metric` takes, in the queries' order.
pub const NAMES: [&str; 6] = [
    "all",
    "lines",
    "statements",
    "functions",
    "branches",
    "mcdc",
];

impl MetricSet {
    /// Every kind: a run without `--metric`.
    pub const ALL: Self = Self {
        branches: true,
        mcdc: true,
    };

    /// The set the given `--metric` values ask for, dependencies added. A
    /// value with a comma, or one that names no kind, is refused with what to
    /// write instead.
    pub fn parse(values: &[String]) -> Result<Self, String> {
        let mut set = Self {
            branches: false,
            mcdc: false,
        };
        for value in values {
            if value.contains(',') {
                let repeated = value
                    .split(',')
                    .filter(|name| !name.is_empty())
                    .map(|name| format!("--metric {name}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                return Err(format!(
                    "--metric takes one kind: repeat the flag ({repeated})"
                ));
            }
            match value.as_str() {
                "all" => return Ok(Self::ALL),
                "lines" | "statements" | "functions" => {}
                "branches" => set.branches = true,
                "mcdc" => {
                    set.branches = true;
                    set.mcdc = true;
                }
                other => {
                    return Err(format!(
                        "--metric {other} is no coverage kind; use one of {}",
                        NAMES.join(", ")
                    ));
                }
            }
        }
        Ok(set)
    }

    /// The set a run recorded (`RunMetadata::metrics`): every kind when it
    /// recorded none.
    pub fn recorded(names: Option<&[String]>) -> Self {
        names.map_or(Self::ALL, |names| Self::parse(names).unwrap_or(Self::ALL))
    }

    pub fn is_all(self) -> bool {
        self == Self::ALL
    }

    pub fn measures(self, metric: Metric) -> bool {
        match metric {
            Metric::Branches => self.branches,
            Metric::Mcdc => self.mcdc,
        }
    }

    /// The kinds it leaves out.
    pub fn not_measured(self) -> Vec<Metric> {
        [Metric::Branches, Metric::Mcdc]
            .into_iter()
            .filter(|metric| !self.measures(*metric))
            .collect()
    }

    /// The names a run records: `None` for every kind, as a run recorded
    /// before `--metric` existed reads.
    pub fn names(self) -> Option<Vec<String>> {
        if self.is_all() {
            return None;
        }
        let mut names = vec!["lines".to_owned(), "statements".into(), "functions".into()];
        if self.branches {
            names.push("branches".into());
        }
        Some(names)
    }

    /// What a run says it measures, on its first line and in its summary.
    pub fn announcement(self) -> String {
        let mut measured = vec!["lines", "statements", "functions"];
        if self.branches {
            measured.push("branches");
        }
        let off = self
            .not_measured()
            .iter()
            .map(|metric| metric.title())
            .collect::<Vec<_>>();
        format!(
            "Measuring {} ({} off: not measured in this run)",
            measured.join(", "),
            off.join(" and ")
        )
    }

    fn bits(self) -> u8 {
        1 | u8::from(self.branches) << 1 | u8::from(self.mcdc) << 2
    }

    fn of_bits(bits: u8) -> Self {
        if bits == 0 {
            return Self::ALL;
        }
        Self {
            branches: bits & 2 != 0,
            mcdc: bits & 4 != 0,
        }
    }
}

/// The set this process's run measures, set once by the CLI before it runs.
static SELECTED: AtomicU8 = AtomicU8::new(0);

/// Sets the set this process's run measures.
pub fn select(set: MetricSet) {
    SELECTED.store(set.bits(), Ordering::SeqCst);
}

/// The set this process's run measures: every kind unless the CLI said less.
pub fn selected() -> MetricSet {
    MetricSet::of_bits(SELECTED.load(Ordering::SeqCst))
}

impl MetricSet {
    /// A summary with the kinds the set leaves out cleared: nothing to measure
    /// there, which is what a run that never placed their probes holds, and
    /// what every view reads alongside the kinds it names as not measured.
    pub fn clear(self, summary: &mut crate::coverage_analysis::CoverageSummary) {
        let empty = crate::coverage_analysis::CoverageCount {
            covered: 0,
            total: 0,
            percentage: 100.0,
        };
        if !self.mcdc {
            summary.decisions = 0;
            summary.executed_decisions = 0;
            summary.covered_decisions = 0;
            summary.conditions = 0;
            summary.covered_conditions = 0;
            summary.condition_coverage_pct = 100.0;
            summary.condition_outcomes = empty.clone();
        }
        if !self.branches {
            summary.branches = empty.clone();
            summary.decision_outcomes = empty.clone();
            summary.value_selections = empty;
        }
    }
}

impl MetricSet {
    /// A run view with the kinds the set leaves out cleared, in its totals
    /// and in every file: nothing eligible, not applicable.
    pub fn clear_view(self, view: &mut crate::run_view::RunView) {
        let left_out = |metric: crate::run_view::Metric| match metric {
            crate::run_view::Metric::Branches => !self.branches,
            crate::run_view::Metric::Mcdc => !self.mcdc,
            _ => false,
        };
        view.totals
            .iter_mut()
            .chain(
                view.files
                    .iter_mut()
                    .flat_map(|file| file.metrics.iter_mut()),
            )
            .filter(|metric| left_out(metric.metric))
            .for_each(|metric| {
                metric.covered = 0;
                metric.eligible = 0;
                metric.applicability = crate::run_view::Applicability::NotApplicable;
            });
        if !self.branches {
            view.files
                .iter_mut()
                .for_each(|file| file.missing_branches.clear());
        }
    }
}
