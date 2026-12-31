//! Weak mutation (Howden 1982) for JavaScript and TypeScript: how far one
//! run's tests got toward killing each StrykerJS mutant, from what the run
//! observed at the evidence `js_mutant_links` linked it to.
//!
//! A mutant is reached when a test ran its code, and infected when some
//! evaluation there gave the mutant another value than the original's. A
//! mutant no test infects cannot be killed by these tests, so `NotInfected`
//! and `NotReached` are claims about StrykerJS's results: each must be a
//! StrykerJS survivor. Every rule below that says either is sound only from
//! what was recorded; where the record cannot tell, the verdict is
//! `Unknown`. `Infected` is a candidate kill, not a kill.
//!
//! A server process records hits and decision vectors, and the outcomes of
//! its comparisons, selections and probes as records the report reads as a
//! snapshot's values. A runtime older than those records wrote none, and
//! says nothing of it: a `NotInfected` or `NotReached` read from values is
//! `Unknown` when the mutant's statement ran in a server process whose
//! records do not say they carry values (`SERVER_VALUES_RECORD`). Its
//! outcomes there are missing, not absent.
//!
//! Every rule reads a link made from exact spans, never matched text.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use crate::coverage_analysis::McdcVector;
use crate::coverage_index::{IndexedMutant, MutantStatus, MutationResults, Untestable};
use crate::coverage_report::{RawTestResult, SERVER_VALUES_RECORD};
use crate::js_mutant_links::{BranchRole, CandidateMutant, MutantsFile};

/// How far the run's tests got toward killing a mutant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    /// No test ran the mutated code.
    NotReached,
    /// Reached, but every evaluation gave the mutant the original's value.
    NotInfected,
    /// Some evaluation gave the mutant another value. A `proxy` infection is
    /// only that the code around it ran (a block or call removed).
    Infected { proxy: bool },
    /// Reached, but the run cannot tell.
    Unknown,
    /// No input can make it differ, by a static rule (`js_static_mutants`).
    Equivalent,
}

/// Why: a stable short code, and a sentence that says, for a mutant not
/// infected, which input is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reason {
    pub code: &'static str,
    pub sentence: String,
}

/// One evaluation of a decision: its conditions' values (`None` where one
/// was not evaluated) and its outcome.
pub(crate) type Vector = (Vec<Option<bool>>, bool);

/// What one run observed, as plain data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Observations {
    /// Every point hit, branch outcomes (`id:short`, `id:continued`) among
    /// them.
    pub hits: HashSet<String>,
    /// The hits a server process recorded without saying it records values:
    /// a runtime older than its value records.
    pub server_hits: HashSet<String>,
    /// The hits of tests measured without the probes (a merged run's
    /// `testsWithoutValues`): they ran the code and recorded no values.
    pub unvalued_hits: HashSet<String>,
    /// Each decision's evaluations.
    pub decisions: HashMap<String, Vec<Vector>>,
    /// Each logical selection's outcomes: whether its right side produced
    /// the value, and whether the value was truthy.
    pub logicals: HashMap<String, HashSet<(bool, bool)>>,
    /// Each comparison or infection probe site's outcomes.
    pub comparisons: HashMap<String, HashSet<String>>,
}

const BLOCK_STATEMENT: &str = "BlockStatement";

/// The mutant's status, and why.
pub(crate) fn verdict(mutant: &CandidateMutant, observations: &Observations) -> (Status, Reason) {
    verdict_also_hit(mutant, observations, None)
}

/// `verdict`, with `also_hit` counted among the points `observations` hit:
/// what a copy of them with that point added would say, without the copy,
/// which for a record of a large run is most of planning its mutants.
pub(crate) fn verdict_also_hit(
    mutant: &CandidateMutant,
    observations: &Observations,
    also_hit: Option<&str>,
) -> (Status, Reason) {
    // Decided from the program alone, before reach or infection: whatever
    // the tests did, they could not have made it differ.
    if let Some(rule) = &mutant.equivalent {
        return (
            Status::Equivalent,
            Reason {
                code: static_code(&rule.rule),
                sentence: rule.reason.clone(),
            },
        );
    }
    let records = Records {
        observations,
        also_hit,
        read: Cell::new(false),
    };
    let (status, reason) = decide(mutant, &records);
    let ran_in = |hits: &HashSet<String>| {
        [&mutant.statement, &mutant.function]
            .into_iter()
            .flatten()
            .any(|point| hits.contains(point))
    };
    let unkilled = records.read.get() && matches!(status, Status::NotReached | Status::NotInfected);
    if unkilled && ran_in(&observations.server_hits) {
        return (
            Status::Unknown,
            reason_of(
                "server-process",
                format!(
                    "ran in a server process whose records carry no values ({})",
                    reason.sentence
                ),
            ),
        );
    }
    if unkilled && ran_in(&observations.unvalued_hits) {
        return (
            Status::Unknown,
            reason_of(
                "values-not-recorded",
                format!(
                    "ran in tests of a merged run measured without the probes, which recorded no values ({})",
                    reason.sentence
                ),
            ),
        );
    }
    (status, reason)
}

/// The outcome records an older runtime's server process does not make,
/// noting each read.
struct Records<'o> {
    observations: &'o Observations,
    also_hit: Option<&'o str>,
    read: Cell<bool>,
}

impl Records<'_> {
    fn comparisons(&self, site: &str) -> Option<&HashSet<String>> {
        self.read.set(true);
        self.observations
            .comparisons
            .get(site)
            .filter(|outcomes| !outcomes.is_empty())
    }

    fn logicals(&self, branch: &str) -> Option<&HashSet<(bool, bool)>> {
        self.read.set(true);
        self.observations
            .logicals
            .get(branch)
            .filter(|outcomes| !outcomes.is_empty())
    }

    fn hit(&self, id: &str) -> bool {
        self.also_hit == Some(id) || self.observations.hits.contains(id)
    }

    fn vectors(&self, decision: &str) -> &[Vector] {
        self.observations
            .decisions
            .get(decision)
            .map_or(&[], Vec::as_slice)
    }
}

/// A static rule's code as a reason's: one this build knows, or `static`
/// for one a newer `mutants.json` names.
fn static_code(rule: &str) -> &'static str {
    [crate::js_static_mutants::ZERO_GUARDED]
        .into_iter()
        .find(|known| *known == rule)
        .unwrap_or("static")
}

fn reason_of(code: &'static str, sentence: impl Into<String>) -> Reason {
    Reason {
        code,
        sentence: sentence.into(),
    }
}

fn verdict_of(status: Status, code: &'static str, sentence: impl Into<String>) -> (Status, Reason) {
    (status, reason_of(code, sentence))
}

const INFECTED: Status = Status::Infected { proxy: false };
const PROXY: Status = Status::Infected { proxy: true };

/// Code as one short line, quoted.
fn quoted(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = if flat.chars().count() > 60 {
        format!("{}…", flat.chars().take(59).collect::<String>())
    } else {
        flat
    };
    format!("`{short}`")
}

/// A binary, logical or assignment mutant's operator and operands.
fn operands(mutant: &CandidateMutant) -> Option<(&str, String, String)> {
    let operator = mutant.operator.as_ref()?;
    let left = mutant.original.get(..operator.at)?;
    let right = mutant.original.get(operator.at + operator.text.len()..)?;
    // A Python comparison mutant's span starts at its operator
    // (`python_mutants`): the operand before it is not in its text.
    let left = match left.trim() {
        "" => "the operand before it".to_owned(),
        left => quoted(left),
    };
    Some((operator.text.as_str(), left, quoted(right.trim())))
}

fn decide(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    if let Some(decided) = pit_mutator(mutant, records) {
        return decided;
    }
    if let Some(unreached) = reach(mutant, records) {
        return unreached;
    }
    match mutant.mutator.as_str() {
        // Python's (`python_mutants`): a new literal, name or keyword.
        "StringLiteral" | "BooleanLiteral" | "ArrayDeclaration" | "ObjectLiteral"
        | "UpdateOperator" | "Regex" | "NumberLiteral" | "Name" | "DictKeyword" => verdict_of(
            INFECTED,
            "reached",
            "the code ran, and this replacement differs wherever it is evaluated",
        ),
        BLOCK_STATEMENT | "CallExpression" | "LoopControl" => {
            if mutant.statement.is_some() {
                verdict_of(
                    PROXY,
                    "statement-ran",
                    "the statement around it ran (a proxy: removing it may change nothing)",
                )
            } else {
                verdict_of(
                    PROXY,
                    "function-ran",
                    "the function ran (a proxy: emptying it may change nothing)",
                )
            }
        }
        "EqualityOperator" => equality_operator(mutant, records),
        "ConditionalExpression" => conditional_expression(mutant, records),
        "OptionalChaining" => optional_chaining(mutant, records),
        "LogicalOperator" => logical_operator(mutant, records),
        "ArithmeticOperator" | "AssignmentOperator" | "MethodExpression" => {
            probed_operation(mutant, records)
        }
        "ArrowFunction" => arrow_function(mutant, records),
        "UnaryOperator" if mutant.replacement == "removed" && mutant.original.starts_with('!') => {
            verdict_of(
                INFECTED,
                "reached",
                "the code ran, and `!x` differs from `x` wherever it is evaluated",
            )
        }
        "UnaryOperator"
            if mutant.replacement == "removed"
                && mutant.original.starts_with('-')
                && mutant.probe.is_some() =>
        {
            rust_valued(mutant, records)
        }
        "UnaryOperator" if mutant.replacement == "removed" && mutant.original.starts_with('-') => {
            verdict_of(
                Status::Unknown,
                "no-operand-probe",
                "the code ran; `-x` and `x` differ unless `x` is 0, and no probe recorded `x`",
            )
        }
        RUST_FN_VALUE | "BinaryOperator" | "MatchArm" | "MatchArmGuard" | "StructField" => {
            rust_operator(mutant, records)
        }
        // Go's (`go_mutants`): a value probe decides an operation's mutant
        // where the run put one, as it does an arithmetic one's.
        "UnaryOperator" | "INVERT_NEGATIVES" | "INVERT_BITWISE" | "INVERT_BWASSIGN"
            if mutant.probe.is_some() =>
        {
            probed_operation(mutant, records)
        }
        // `break` to `continue` differs where the loop has more to run: the
        // statement having run says only that it might.
        "INVERT_LOOPCTRL" => verdict_of(
            PROXY,
            "statement-ran",
            "the statement ran (a proxy: at a loop's last turn the two may do the same)",
        ),
        // Another language's mutator whose probe evaluated the original and
        // the replacement side by side: `differs` or `same` at each
        // evaluation (`docs/design/mutation-drivers.md`).
        _ if mutant.probe.is_some() => probed_operation(mutant, records),
        other => verdict_of(
            Status::Unknown,
            "no-rule",
            format!("no rule decides {other} mutants yet"),
        ),
    }
}

/// PIT's mutators (`jvm_mutants`), decided by their value probes where the
/// run placed one, and by reach otherwise. `None` for another mutator.
fn pit_mutator(mutant: &CandidateMutant, records: &Records<'_>) -> Option<(Status, Reason)> {
    let name = mutant.mutator.as_str();
    let returns = matches!(
        name,
        "PrimitiveReturns"
            | "BooleanTrueReturnVals"
            | "BooleanFalseReturnVals"
            | "NullReturnVals"
            | "EmptyObjectReturnVals"
    );
    if !returns
        && !matches!(
            name,
            "ConditionalsBoundary"
                | "NegateConditionals"
                | "Math"
                | "Increments"
                | "InvertNegs"
                | "VoidMethodCall"
        )
    {
        return None;
    }
    // A Kotlin expression body's reach probe says only whether the body
    // ran: where it did not, the mutant was not reached; where it did, the
    // mutant is decided as one with no probe is.
    let body_reach = mutant
        .probe
        .as_ref()
        .filter(|site| site.ends_with("#reach"));
    if body_reach.is_some_and(|site| records.comparisons(site).is_none()) {
        return Some(verdict_of(
            Status::NotReached,
            "not-evaluated",
            "the mutated code never ran",
        ));
    }
    // A probe that was placed and recorded nothing says its code never ran:
    // that holds where no statement point does (a Kotlin expression body).
    let site = mutant
        .compare
        .as_ref()
        .or(mutant.probe.as_ref().filter(|_| body_reach.is_none()));
    if let Some(site) = site {
        let Some(outcomes) = records.comparisons(site) else {
            return Some(verdict_of(
                Status::NotReached,
                "not-evaluated",
                "the mutated code never ran",
            ));
        };
        let only = |allowed: &[&str]| {
            outcomes
                .iter()
                .all(|outcome| allowed.contains(&outcome.as_str()))
        };
        return Some(match name {
            "ConditionalsBoundary" => {
                if outcomes.contains("eq") {
                    verdict_of(INFECTED, "operands-equal", "the operands were equal")
                } else if only(&["lt", "gt", "unordered"]) {
                    let shown = operands(mutant)
                        .map(|(_, left, right)| format!("{left} never equal to {right}"))
                        .unwrap_or_else(|| "the operands were never equal".to_owned());
                    verdict_of(Status::NotInfected, "operands-never-equal", shown)
                } else {
                    verdict_of(
                        Status::Unknown,
                        "unrecorded-outcome",
                        "outcomes the probe does not name",
                    )
                }
            }
            "NegateConditionals" => {
                verdict_of(INFECTED, "condition-evaluated", "the condition ran")
            }
            _ if returns => {
                let same: &[&str] = match (name, mutant.replacement.as_str()) {
                    ("PrimitiveReturns", _) => &["zero"],
                    ("BooleanTrueReturnVals", _) => &["true", "boolean-true"],
                    ("BooleanFalseReturnVals", _) => &["false", "boolean-false"],
                    ("NullReturnVals", _) => &["null"],
                    (_, "\"\"") => &["empty-string"],
                    (_, "emptyList") => &["empty-list"],
                    (_, "emptySet") => &["empty-set"],
                    (_, "emptyMap") => &["empty-map"],
                    (_, "Optional.empty") => &["empty-optional"],
                    (_, "0") => &["boxed-zero"],
                    _ => &[],
                };
                if only(same) {
                    verdict_of(
                        Status::NotInfected,
                        "returned-replacement",
                        format!("every evaluation returned {} already", mutant.replacement),
                    )
                } else {
                    verdict_of(INFECTED, "returned-other", "it returned another value")
                }
            }
            _ => {
                if outcomes.contains("differs") {
                    verdict_of(INFECTED, "value-differs", "the mutant's value differed")
                } else if only(&["same"]) {
                    verdict_of(
                        Status::NotInfected,
                        "value-same",
                        "the mutant's value was the original's at every evaluation",
                    )
                } else {
                    verdict_of(
                        Status::Unknown,
                        "unrecorded-outcome",
                        "outcomes the probe does not name",
                    )
                }
            }
        });
    }
    if let Some(unreached) = reach(mutant, records) {
        return Some(unreached);
    }
    Some(match name {
        "Increments" | "NegateConditionals" => verdict_of(
            INFECTED,
            "reached",
            "the code ran, and this replacement differs wherever it is evaluated",
        ),
        "VoidMethodCall" => verdict_of(
            PROXY,
            "statement-ran",
            "the call ran (a proxy: removing it may change nothing)",
        ),
        _ => verdict_of(
            Status::Unknown,
            "no-probe",
            "no probe recorded its operands",
        ),
    })
}

/// cargo-mutants' function body replacement.
const RUST_FN_VALUE: &str = "FnValue";

/// A cargo-mutants mutant the run reached (`rust_mutants`).
fn rust_operator(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    if mutant.probe.is_some() || mutant.compare.is_some() {
        return rust_valued(mutant, records);
    }
    let replacement = mutant.replacement.as_str();
    match mutant.mutator.as_str() {
        RUST_FN_VALUE if replacement == "()" => verdict_of(
            PROXY,
            "function-ran",
            "the function ran (a proxy: emptying it may change nothing)",
        ),
        RUST_FN_VALUE => verdict_of(
            Status::Unknown,
            "no-return-probe",
            format!("the function ran, and no probe recorded whether it returned {replacement}"),
        ),
        "MatchArm" => verdict_of(
            PROXY,
            "arm-selected",
            "the arm was selected (a proxy: with it deleted the `_` arm runs, which may do the same)",
        ),
        "MatchArmGuard" => {
            let Some(decision) = &mutant.decision else {
                return verdict_of(
                    Status::Unknown,
                    "no-decision",
                    "the run measured no outcome of the guard",
                );
            };
            let forced = replacement == "true";
            let vectors = records.vectors(&decision.id);
            if vectors.is_empty() {
                return verdict_of(
                    Status::NotReached,
                    "guard-not-evaluated",
                    "the guard never ran",
                );
            }
            if vectors.iter().any(|(_, outcome)| *outcome != forced) {
                return verdict_of(
                    INFECTED,
                    "guard-differs",
                    format!(
                        "the guard was {} where the mutant makes it {forced}",
                        !forced
                    ),
                );
            }
            verdict_of(
                Status::NotInfected,
                "guard-always-same",
                format!("the guard was {forced} at every evaluation, as the mutant makes it"),
            )
        }
        "BinaryOperator" => {
            let operator = mutant
                .operator
                .as_ref()
                .map_or("", |operator| operator.text.as_str());
            if matches!((operator, replacement), ("==", "!=") | ("!=", "==")) {
                return verdict_of(
                    INFECTED,
                    "comparison-evaluated",
                    "the comparison ran, and its negation differs at every evaluation",
                );
            }
            verdict_of(
                Status::Unknown,
                "no-operand-probe",
                format!(
                    "the code ran, and no probe recorded whether `{operator}` and `{replacement}` give the same value there"
                ),
            )
        }
        _ => verdict_of(
            Status::Unknown,
            "no-field-probe",
            "the code ran, and no probe recorded whether the field's value differs from the base's",
        ),
    }
}

/// A cargo-mutants mutant read through its value probe (`rust_value_probes`).
/// A probe records an outcome at every evaluation, `unknown` where it cannot
/// read the operands, so its silence is an expression that never ran.
fn rust_valued(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let replacement = mutant.replacement.as_str();
    if let Some(site) = &mutant.compare {
        let operator = mutant
            .operator
            .as_ref()
            .map_or("", |operator| operator.text.as_str());
        let Some(relations) = records.comparisons(site) else {
            return verdict_of(
                Status::NotReached,
                "comparison-not-evaluated",
                "the comparison never ran",
            );
        };
        let value = |operator: &str, relation: &str| match relation {
            "unordered" => Some(operator == "!="),
            _ if matches!(operator, "==" | "!=") => Some((relation == "eq") == (operator == "==")),
            _ => relational_value(operator, relation),
        };
        // A set has no observation order. Cite the same actual differing
        // relation on every read, even when several prove infection.
        let mut unknown = false;
        let differing = relations
            .iter()
            .filter(
                |relation| match value(operator, relation).zip(value(replacement, relation)) {
                    Some((original, mutated)) => original != mutated,
                    None => {
                        unknown = true;
                        false
                    }
                },
            )
            .min();
        if let Some(relation) = differing {
            return verdict_of(
                INFECTED,
                "comparison-differs",
                format!(
                    "the operands were {relation}, where `{replacement}` gives the other value"
                ),
            );
        }
        if unknown {
            return verdict_of(
                Status::Unknown,
                "non-primitive-operands",
                "operands the probe could not order",
            );
        }
        return verdict_of(
            Status::NotInfected,
            "comparison-same",
            format!("`{operator}` and `{replacement}` gave the same value at every evaluation"),
        );
    }
    // Sent here with a comparison site, handled above, or a probe.
    let site = mutant
        .probe
        .as_ref()
        .expect("a Rust mutant read through its values has a probe or a comparison site");
    if mutant.mutator == RUST_FN_VALUE {
        // The body replaced also skips what it does: a return value that
        // matches proves nothing, one that differs infects.
        let class = match replacement {
            "true" | "1" | "1.0" => "1",
            "false" | "0" | "0.0" => "0",
            "-1" | "-1.0" => "-1",
            _ => "",
        };
        let returned = records.comparisons(site);
        if !class.is_empty()
            && let Some(outcomes) = returned
            && outcomes
                .iter()
                .any(|outcome| outcome != class && outcome != "unknown")
        {
            return verdict_of(
                INFECTED,
                "returned-other",
                format!("the function returned other than {replacement} (or ended by a panic)"),
            );
        }
        return verdict_of(
            Status::Unknown,
            "returned-same",
            format!(
                "the function ran, and returned no value other than {replacement}: what it does besides may still differ"
            ),
        );
    }
    let Some(outcomes) = records.comparisons(site) else {
        return verdict_of(
            Status::NotReached,
            "not-evaluated",
            "the expression never ran",
        );
    };
    let differing = ["differs", "nonzero"];
    if outcomes
        .iter()
        .any(|outcome| differing.contains(&outcome.as_str()))
    {
        return verdict_of(
            INFECTED,
            "replacement-differs",
            "the mutant's value differed from the original's",
        );
    }
    if outcomes
        .iter()
        .all(|outcome| matches!(outcome.as_str(), "same" | "zero"))
    {
        return verdict_of(
            Status::NotInfected,
            "replacement-same",
            "the mutant's value was the original's at every evaluation",
        );
    }
    verdict_of(
        Status::Unknown,
        "non-primitive-operands",
        "operands the probe could not read",
    )
}

/// Whether the mutated code ran: its statement, and its function where the
/// function is not around the statement (a concise arrow's body), must both
/// have been hit. A function body, which no statement contains, is reached
/// by its function.
fn reach(mutant: &CandidateMutant, records: &Records<'_>) -> Option<(Status, Reason)> {
    let statement = mutant.statement.as_deref();
    if statement.is_none() && !matches!(mutant.mutator.as_str(), BLOCK_STATEMENT | RUST_FN_VALUE) {
        return Some(verdict_of(
            Status::Unknown,
            "no-statement-point",
            "no statement point contains it",
        ));
    }
    if let Some(statement) = statement
        && !records.hit(statement)
    {
        return Some(verdict_of(
            Status::NotReached,
            "statement-not-run",
            "no test ran its statement",
        ));
    }
    // C# records which arm of ?? ran, even when both share one statement.
    if let Some(branch) = &mutant.branch
        && branch.id.starts_with("csharp:logical-value:")
        && !records.hit(&format!("{}:null", branch.id))
    {
        return Some(verdict_of(
            Status::NotReached,
            "fallback-not-run",
            "no test evaluated the right operand of ??",
        ));
    }
    match mutant.function.as_deref() {
        Some(function) if !records.hit(function) => Some(verdict_of(
            Status::NotReached,
            "function-not-run",
            "no test called its function",
        )),
        None if statement.is_none() => Some(verdict_of(
            Status::Unknown,
            "no-point",
            "no statement or function point contains it",
        )),
        _ => None,
    }
}

const BOUNDARIES: &[(&str, &str)] = &[("<", "<="), ("<=", "<"), (">", ">="), (">=", ">")];

/// A Python probe site: one the runtime stops probing once a test's mutant
/// infected it, so that a later test records nothing there.
fn python_site(site: &str) -> bool {
    let kind = site.rsplit_once('#').map_or("compare", |(_, kind)| kind);
    let python = site
        .split(':')
        .next()
        .is_some_and(|file| file.ends_with(".py"));
    python && PYTHON_PROBES.contains(&kind)
}

/// The kinds of Python's value probes (`python_mutants::ProbeTarget`); a
/// comparison's site has no kind in its name.
const PYTHON_PROBES: &[&str] = &[
    "compare", "arith", "none", "sign", "method", "iffalse", "iftrue",
];

/// A comparison's probe that recorded nothing: it never ran, or, for
/// Python, another test's mutant already decided it.
fn unrecorded_comparison(site: &str) -> (Status, Reason) {
    if python_site(site) {
        return verdict_of(
            Status::Unknown,
            "value-not-recorded",
            "no relation recorded: never evaluated, or no longer probed once another test's mutant infected it",
        );
    }
    verdict_of(
        Status::NotReached,
        "comparison-not-evaluated",
        "the comparison never ran",
    )
}

fn relational(operator: &str) -> bool {
    matches!(operator, "<" | "<=" | ">" | ">=")
}

/// A relational comparison's value for a recorded relation of its operands:
/// `None` for operands the probe could not order (`other`, or anything it
/// does not know).
fn relational_value(operator: &str, relation: &str) -> Option<bool> {
    match relation {
        "lt" => Some(matches!(operator, "<" | "<=")),
        "eq" => Some(matches!(operator, "<=" | ">=")),
        "gt" => Some(matches!(operator, ">" | ">=")),
        // NaN: false for every relational operator.
        "unordered" => Some(false),
        _ => None,
    }
}

fn equality_operator(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let Some((operator, left, right)) = operands(mutant) else {
        return verdict_of(Status::Unknown, "no-operator", "its operator is not known");
    };
    let replacement = mutant.replacement.as_str();
    if BOUNDARIES.contains(&(operator, replacement)) {
        let Some(site) = &mutant.compare else {
            return verdict_of(
                Status::Unknown,
                "no-comparison-probe",
                format!("needs {left} == {right}, and no probe recorded the operands"),
            );
        };
        let Some(relations) = records.comparisons(site) else {
            return unrecorded_comparison(site);
        };
        if relations.contains("eq") {
            return verdict_of(INFECTED, "operands-equal", "the operands were equal");
        }
        if relations
            .iter()
            .any(|relation| !matches!(relation.as_str(), "lt" | "gt" | "unordered"))
        {
            return verdict_of(
                Status::Unknown,
                "non-primitive-operands",
                "operands the probe could not order",
            );
        }
        return verdict_of(
            Status::NotInfected,
            "operands-never-equal",
            format!("{left} never equal to {right}"),
        );
    }
    // The operator negated: every evaluation differs, but for a relational
    // one whose operands are not ordered (NaN), which is false either way.
    if let Some(site) = &mutant.compare {
        let Some(outcomes) = records.comparisons(site) else {
            return unrecorded_comparison(site);
        };
        if !relational(operator) {
            return verdict_of(INFECTED, "comparison-evaluated", "the comparison ran");
        }
        if outcomes
            .iter()
            .any(|relation| matches!(relation.as_str(), "lt" | "eq" | "gt"))
        {
            return verdict_of(
                INFECTED,
                "comparison-evaluated",
                "the comparison ran on ordered operands",
            );
        }
        if outcomes.iter().all(|relation| relation == "unordered") {
            return verdict_of(
                Status::NotInfected,
                "operands-never-ordered",
                format!("{left} and {right} never ordered (always NaN)"),
            );
        }
        return verdict_of(
            Status::Unknown,
            "non-primitive-operands",
            "operands the probe could not order",
        );
    }
    if let Some(decision) = &mutant.decision {
        let vectors = records.vectors(&decision.id);
        return match (decision.condition, decision.prefix) {
            (Some(index), _) => {
                if vectors
                    .iter()
                    .any(|(values, _)| values.get(index).copied().flatten().is_some())
                {
                    verdict_of(INFECTED, "condition-evaluated", "the condition ran")
                } else {
                    verdict_of(
                        Status::NotReached,
                        "condition-not-evaluated",
                        "the condition never ran",
                    )
                }
            }
            (None, None) if !vectors.is_empty() => {
                verdict_of(INFECTED, "decision-evaluated", "the decision ran")
            }
            (None, None) => verdict_of(
                Status::NotReached,
                "decision-not-evaluated",
                "the decision never ran",
            ),
            (None, Some(_)) => verdict_of(
                Status::Unknown,
                "no-rule",
                "a comparison is never several conditions",
            ),
        };
    }
    verdict_of(
        INFECTED,
        "statement-ran",
        "the statement ran (a comparison outside a decision)",
    )
}

/// The truthiness a short-circuit evaluation gives the first conditions of
/// a decision made of `&&` and `||`: the last one evaluated decides.
fn prefix_value(values: &[Option<bool>], width: usize) -> Option<bool> {
    values.iter().take(width).rev().find_map(|value| *value)
}

fn not_infected_unless_value_used(
    mutant: &CandidateMutant,
    code: &'static str,
    sentence: String,
) -> (Status, Reason) {
    if mutant.value_used {
        return verdict_of(
            Status::Unknown,
            "value-used",
            format!("{sentence} in truthiness, but its value is used, not only its truthiness"),
        );
    }
    verdict_of(Status::NotInfected, code, sentence)
}

fn conditional_expression(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let (status, reason) = conditional_value(mutant, records);
    if status == Status::NotInfected && mutant.effects {
        return verdict_of(
            Status::Unknown,
            "condition-effects",
            format!(
                "{} has effects the replacement skips ({})",
                quoted(&mutant.original),
                reason.sentence
            ),
        );
    }
    (status, reason)
}

/// `conditional_expression` from the condition's values alone.
fn conditional_value(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let forced = match mutant.replacement.as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return verdict_of(
                Status::Unknown,
                "other-form",
                "a switch case emptied or a loop given a false test: no rule yet",
            );
        }
    };
    let original = quoted(&mutant.original);
    if let Some(decision) = &mutant.decision {
        let vectors = records.vectors(&decision.id);
        if vectors.is_empty() {
            return verdict_of(
                Status::NotReached,
                "decision-not-evaluated",
                "the decision never ran",
            );
        }
        let (values, code, sentence) = match (decision.condition, decision.prefix) {
            (Some(index), _) => (
                vectors
                    .iter()
                    .map(|(values, _)| values.get(index).copied().flatten())
                    .filter(Option::is_some)
                    .collect::<HashSet<_>>(),
                "condition-always",
                format!("condition {original} always {forced}"),
            ),
            (None, Some(width)) => (
                vectors
                    .iter()
                    .map(|(values, _)| prefix_value(values, width))
                    .collect(),
                "conditions-always",
                format!("{original} always {forced}"),
            ),
            (None, None) => (
                vectors.iter().map(|(_, outcome)| Some(*outcome)).collect(),
                "decision-always",
                format!("decision always {forced}"),
            ),
        };
        if values.is_empty() {
            return verdict_of(
                Status::NotReached,
                "condition-not-evaluated",
                "the condition never ran",
            );
        }
        if values.contains(&Some(!forced)) {
            return verdict_of(
                INFECTED,
                "opposite-value",
                format!("{original} was {} at least once", !forced),
            );
        }
        if values.contains(&None) {
            return verdict_of(
                Status::Unknown,
                "short-circuited",
                "evaluations that stopped before it",
            );
        }
        return not_infected_unless_value_used(mutant, code, sentence);
    }
    if let Some(site) = &mutant.compare {
        let Some(outcomes) = records.comparisons(site) else {
            return verdict_of(
                Status::NotReached,
                "comparison-not-evaluated",
                "the comparison never ran",
            );
        };
        let operator = mutant
            .operator
            .as_ref()
            .map_or("", |operator| operator.text.as_str());
        let values = outcomes
            .iter()
            .map(|outcome| {
                if relational(operator) {
                    relational_value(operator, outcome)
                } else {
                    match outcome.as_str() {
                        "true" => Some(true),
                        "false" => Some(false),
                        _ => None,
                    }
                }
            })
            .collect::<HashSet<_>>();
        if values.contains(&Some(!forced)) {
            return verdict_of(
                INFECTED,
                "opposite-value",
                format!("{original} was {} at least once", !forced),
            );
        }
        if values.contains(&None) {
            return verdict_of(
                Status::Unknown,
                "non-primitive-operands",
                "operands the probe could not compare",
            );
        }
        return not_infected_unless_value_used(
            mutant,
            "comparison-always",
            format!("{original} always {forced}"),
        );
    }
    // A C# fallback says only that the expression ran, not what it returned.
    if let Some(branch) = mutant
        .branch
        .as_ref()
        .filter(|b| !b.id.starts_with("csharp:"))
    {
        let Some(outcomes) = records.logicals(&branch.id) else {
            return verdict_of(
                Status::NotReached,
                "selection-not-evaluated",
                "the selection never ran",
            );
        };
        let operator = branch.operator.trim_end_matches('=');
        let values = match branch.role {
            BranchRole::Value => outcomes.iter().map(|(_, truthy)| *truthy).collect(),
            // The left operand's truthiness follows from which side gave
            // the value; the right one's is the value's when it ran.
            BranchRole::Left => outcomes
                .iter()
                .map(|(right, truthy)| match operator {
                    "&&" => *right || *truthy,
                    _ => !*right && *truthy,
                })
                .collect(),
            BranchRole::Right => outcomes
                .iter()
                .filter(|(right, _)| *right)
                .map(|(_, truthy)| *truthy)
                .collect::<HashSet<_>>(),
        };
        if values.is_empty() {
            return verdict_of(
                Status::NotReached,
                "operand-not-evaluated",
                "the right operand never ran",
            );
        }
        if values.contains(&!forced) {
            return verdict_of(
                INFECTED,
                "opposite-value",
                format!("{original} was {} at least once", truthy_word(!forced)),
            );
        }
        return not_infected_unless_value_used(
            mutant,
            "operand-always",
            format!("{original} always {}", truthy_word(forced)),
        );
    }
    verdict_of(
        Status::Unknown,
        "no-record",
        "used as a value whose truth no probe recorded",
    )
}

fn truthy_word(value: bool) -> &'static str {
    if value { "truthy" } else { "falsy" }
}

fn optional_chaining(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let Some(chain) = &mutant.chain else {
        return verdict_of(
            Status::Unknown,
            "no-chain-point",
            "no optional-chain point at the link",
        );
    };
    if records.hit(&format!("{}:short", chain.id)) {
        return verdict_of(INFECTED, "nullish-seen", "the receiver was nullish");
    }
    if records.hit(&format!("{}:continued", chain.id)) {
        return verdict_of(
            Status::NotInfected,
            "never-nullish",
            format!(
                "the receiver of `{}` in {} never null or undefined",
                mutant.replacement,
                quoted(&mutant.original)
            ),
        );
    }
    // The link never ran: where an earlier link stopped the chain, removing
    // this one's `?` changed nothing.
    if chain
        .earlier
        .iter()
        .any(|earlier| records.hit(&format!("{earlier}:short")))
    {
        return verdict_of(
            Status::NotInfected,
            "earlier-link-nullish",
            "an earlier link of the chain was always nullish",
        );
    }
    verdict_of(
        Status::NotReached,
        "chain-not-evaluated",
        "the chain never ran",
    )
}

fn logical_operator(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let Some(operator) = mutant
        .operator
        .as_ref()
        .map(|operator| operator.text.as_str())
    else {
        return verdict_of(Status::Unknown, "no-operator", "its operator is not known");
    };
    let replacement = mutant.replacement.as_str();
    // `a && b` as `a || b` over two conditions: both evaluated, the two
    // differ exactly when the conditions do.
    if let Some(decision) = &mutant.decision {
        let vectors = records.vectors(&decision.id);
        let pair = match (decision.condition, decision.prefix) {
            (None, Some(2)) => true,
            (None, None) => vectors.iter().all(|(values, _)| values.len() == 2),
            _ => false,
        };
        if pair {
            if vectors.is_empty() {
                return verdict_of(
                    Status::NotReached,
                    "decision-not-evaluated",
                    "the decision never ran",
                );
            }
            let mut infected = false;
            let mut short_circuited = false;
            // There are vectors here: `for_each` has no case of none.
            vectors.iter().for_each(|(values, _)| {
                match (
                    values.first().copied().flatten(),
                    values.get(1).copied().flatten(),
                ) {
                    (Some(left), Some(right)) => infected |= left != right,
                    _ => short_circuited = true,
                }
            });
            if infected {
                return verdict_of(
                    INFECTED,
                    "operands-differ",
                    "one operand was true and the other false",
                );
            }
            if short_circuited {
                return verdict_of(
                    Status::Unknown,
                    "short-circuited",
                    "evaluations that never ran the right operand",
                );
            }
            let (_, left, right) = operands(mutant).unwrap_or_default();
            return not_infected_unless_value_used(
                mutant,
                "operands-agree",
                format!("{left} and {right} never one true and the other false"),
            );
        }
    }
    let Some(branch) = mutant
        .branch
        .as_ref()
        .filter(|branch| branch.role == BranchRole::Value)
    else {
        return verdict_of(
            Status::Unknown,
            "no-selection-point",
            "no logical selection point at the operator",
        );
    };
    let Some(outcomes) = records.logicals(&branch.id) else {
        return verdict_of(
            Status::NotReached,
            "selection-not-evaluated",
            "the selection never ran",
        );
    };
    // Which side gave the value, and its truthiness, imply the left operand
    // where the right one ran.
    let mut infected = false;
    let mut undecided = false;
    // `records.logicals` gives outcomes only where there are some:
    // `for_each` has no case of none.
    outcomes.iter().for_each(|&(right, truthy)| {
        match (operator, replacement) {
            ("&&", "||") if right && !truthy => infected = true,
            ("||", "&&") if right && truthy => infected = true,
            // A falsy left that is present: both give it.
            ("??", "&&") if !right && !truthy => {}
            ("??", "&&") if right && truthy => infected = true,
            _ => undecided = true,
        }
    });
    if infected {
        return verdict_of(
            INFECTED,
            "operators-differ",
            "an evaluation the two operators give different values",
        );
    }
    if undecided {
        return verdict_of(
            Status::Unknown,
            "not-decisive",
            "operand values that do not decide it",
        );
    }
    let (_, left, _) = operands(mutant).unwrap_or_default();
    verdict_of(
        Status::NotInfected,
        "same-value",
        format!("{left} always present and falsy"),
    )
}

fn probed_operation(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    let operator = mutant
        .operator
        .as_ref()
        .map_or("", |operator| operator.text.as_str());
    if mutant.mutator == "AssignmentOperator" && matches!(operator, "&&=" | "||=" | "??=") {
        return verdict_of(
            Status::Unknown,
            "logical-assignment",
            "a logical assignment: no rule yet",
        );
    }
    let Some(site) = &mutant.probe else {
        return verdict_of(Status::Unknown, "no-probe", "no probe at the expression");
    };
    let Some(outcomes) = records.comparisons(site) else {
        // A Python value the mutant replaces with `None` records nothing
        // where its own evaluation raised, which the mutant skips; and a
        // Python site some test's mutant infected is not probed again in
        // its process: its silence is no sign the mutant changes nothing.
        if python_site(site) {
            return verdict_of(
                Status::Unknown,
                "value-not-recorded",
                "no value recorded: never evaluated, its evaluation raised (which the mutant skips), or no longer probed once another test's mutant infected it",
            );
        }
        // A method probe records nothing for a receiver that is not a
        // built-in, so its silence is no sign the call never ran.
        if mutant.mutator == "MethodExpression" {
            return verdict_of(
                Status::Unknown,
                "no-method-record",
                "no record: never called, or on a receiver that is not a built-in",
            );
        }
        return verdict_of(
            Status::NotReached,
            "not-evaluated",
            "the expression never ran",
        );
    };
    if outcomes.contains("differs") {
        return verdict_of(
            INFECTED,
            "replacement-differs",
            "the mutant's replacement gave another value",
        );
    }
    if outcomes.iter().all(|outcome| outcome == "same") {
        let replaced = match &mutant.operator {
            Some(operator) => format!(
                "{} and {}",
                quoted(&mutant.original),
                quoted(&format!(
                    "{}{}{}",
                    &mutant.original[..operator.at],
                    mutant.replacement,
                    &mutant.original[operator.at + operator.text.len()..]
                ))
            ),
            None => format!(
                "{} and its `{}`",
                quoted(&mutant.original),
                mutant.replacement
            ),
        };
        return verdict_of(
            Status::NotInfected,
            "replacement-same",
            format!("{replaced} always gave the same value"),
        );
    }
    verdict_of(
        Status::Unknown,
        "undecided",
        "values the probe could not compare",
    )
}

fn arrow_function(mutant: &CandidateMutant, records: &Records<'_>) -> (Status, Reason) {
    if let Some(site) = &mutant.probe
        && let Some(outcomes) = records.comparisons(site)
    {
        if outcomes.contains("defined") {
            return verdict_of(
                INFECTED,
                "returned-value",
                "the arrow returned a value other than undefined",
            );
        }
        return verdict_of(
            Status::NotInfected,
            "always-undefined",
            "the arrow always returned undefined",
        );
    }
    // Without its own function point, nothing says the arrow ran.
    if mutant.function.is_none() {
        return verdict_of(
            Status::Unknown,
            "no-function-point",
            "no function point says the arrow ran",
        );
    }
    match mutant.arrow {
        Some(arrow) if arrow.effects => verdict_of(
            PROXY,
            "effects-ran",
            "the arrow ran a body with effects (a proxy)",
        ),
        Some(arrow) if arrow.never_undefined => verdict_of(
            INFECTED,
            "never-undefined",
            "the arrow ran, and its body is never undefined",
        ),
        _ => verdict_of(
            Status::Unknown,
            "no-value-record",
            "no record of the values the arrow returned",
        ),
    }
}

/// What the tests of `raw_results` observed between them: every hit,
/// decision vector, logical outcome and probe outcome of every snapshot, and
/// of every record a server process wrote. A process outside the test
/// process (a server a browser test drives) writes records, not snapshots;
/// the outcomes among them were read into a snapshot of the test's as its
/// evidence was read. A test whose records do not say they carry values was
/// measured by a runtime that wrote none: its records' hits are also
/// `server_hits`.
pub(crate) fn observations(raw_results: &[RawTestResult]) -> Observations {
    let mut observations = Observations::default();
    let mut vectors = HashMap::<String, HashSet<Vector>>::new();
    let mut vector = |id: &str, vector: &McdcVector| {
        vectors
            .entry(id.to_owned())
            .or_default()
            .insert((vector.values.clone(), vector.outcome));
    };
    for raw in raw_results {
        for snapshot in raw.runtime.iter().chain(&raw.browser) {
            observations
                .hits
                .extend(snapshot.hits.iter().map(str::to_owned));
            for decision in &snapshot.decisions {
                decision
                    .vectors
                    .iter()
                    .for_each(|each| vector(&decision.id, each));
            }
            for event in &snapshot.events {
                match (event.event_type.as_str(), &event.vector) {
                    ("hit", _) => {
                        observations.hits.insert(event.id.clone());
                    }
                    ("decision", Some(each)) => vector(&event.id, each),
                    _ => {}
                }
            }
            for logical in &snapshot.logicals {
                observations
                    .logicals
                    .entry(logical.id.clone())
                    .or_default()
                    .extend(logical.vectors.iter().map(|each| (each.right, each.truthy)));
            }
            for comparison in &snapshot.comparisons {
                observations
                    .comparisons
                    .entry(comparison.id.clone())
                    .or_default()
                    .extend(comparison.outcomes.iter().cloned());
            }
        }
        let valued = raw
            .server
            .iter()
            .any(|record| record.record_type == SERVER_VALUES_RECORD);
        for record in &raw.server {
            match (record.record_type.as_str(), &record.id, &record.vector) {
                ("hit", Some(id), _) => {
                    observations.hits.insert(id.clone());
                    if !valued {
                        observations.server_hits.insert(id.clone());
                    }
                }
                ("decision", Some(id), Some(each)) => vector(id, each),
                _ => {}
            }
        }
    }
    observations.decisions = vectors
        .into_iter()
        .map(|(id, set)| (id, set.into_iter().collect()))
        .collect();
    observations
}

/// Each mutant the run listed, with its verdict from what the tests of
/// `raw_results` observed; `None` when the run listed none (the probes were
/// off, or the run predates the list).
pub(crate) fn results(
    raw_results: &[RawTestResult],
    listed: Option<MutantsFile>,
) -> Option<MutationResults> {
    let listed = listed?;
    let mutant_set = listed.mutant_set?;
    let mut observations = observations(raw_results);
    let without_values = listed.tests_without_values.iter().collect::<HashSet<_>>();
    if !without_values.is_empty() {
        let unvalued = raw_results
            .iter()
            .filter(|raw| {
                raw.test_id
                    .as_ref()
                    .is_some_and(|id| without_values.contains(id))
            })
            .collect::<Vec<_>>();
        for raw in unvalued {
            let hits = self::observations(std::slice::from_ref(raw)).hits;
            observations.unvalued_hits.extend(hits);
        }
    }
    let mut mutants = Vec::new();
    for (file, candidates) in listed.files {
        let mut verdicts = candidates
            .iter()
            .map(|mutant| {
                let (status, reason) = verdict(mutant, &observations);
                IndexedMutant {
                    file: file.clone(),
                    start: mutant.start,
                    end: mutant.end,
                    mutator: mutant.mutator.clone(),
                    descriptor: mutant.replacement.clone(),
                    original: one_line(&mutant.original),
                    replacement: one_line(&replaced(mutant)),
                    changed: changed(mutant),
                    status: match status {
                        Status::NotReached => MutantStatus::NotReached,
                        Status::NotInfected => MutantStatus::NotInfected,
                        Status::Infected { .. } => MutantStatus::Infected,
                        Status::Unknown => MutantStatus::Unknown,
                        Status::Equivalent => MutantStatus::Equivalent,
                    },
                    proxy: status == PROXY,
                    code: reason.code.to_owned(),
                    reason: reason.sentence,
                    untestable: mutant.untestable.as_ref().and_then(|note| {
                        let kind = Untestable::parse(&note.rule)?;
                        Some((kind, note.reason.clone()))
                    }),
                    log_only: mutant.log_only,
                }
            })
            .collect::<Vec<_>>();
        // StrykerJS's order within a position.
        verdicts.sort_by_key(|mutant| (mutant.start, mutant.end));
        mutants.extend(verdicts);
    }
    Some(MutationResults {
        mutant_set,
        mutants,
    })
}

/// How many characters of code a mutant is listed with.
const ONE_LINE: usize = 120;

/// Code as one line, cut at 120 characters: a block statement's original
/// is a whole function.
fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > ONE_LINE {
        format!("{}…", flat.chars().take(ONE_LINE - 1).collect::<String>())
    } else {
        flat
    }
}

/// Everything shown of a mutant's code: the line it is listed with, its
/// replacement's, and the operands reasons quote. What else a reason
/// quotes is cut from one of those lines (`quoted` shows less of a text than
/// `one_line` does).
type Shown = (
    String,
    String,
    Option<(String, String)>,
    Option<(String, String)>,
);

fn shown(mutant: &CandidateMutant) -> Shown {
    (
        one_line(&mutant.original),
        one_line(&replaced(mutant)),
        operands(mutant).map(|(_, left, right)| (left, right)),
        changed(mutant),
    )
}

/// The mutators whose replacement is the original with one part changed:
/// an operator, a method's name or the call removed, a `!` or a unary
/// operator. Not an optional link, whose part would be its `?` alone.
const SPLICED: &[&str] = &[
    "ArithmeticOperator",
    "EqualityOperator",
    "LogicalOperator",
    "AssignmentOperator",
    "UpdateOperator",
    "UnaryOperator",
    "BooleanLiteral",
    "MethodExpression",
    "BinaryOperator",
];

/// What the mutant changes: the part of the original it replaces and what
/// replaces it, without the start and end they share, each written with `…`
/// where that start or end is left out. Cut where a word or an operator
/// would be split, so `a < b` to `a <= b` is `…<…` to `…<=…`, and a chain
/// without its last call (`xs.filter(f).slice(0, n)` to `xs.filter(f)`) is
/// `….slice(0, n)` to `…`. `None` where they share no start or end, or the
/// mutant is not one of `SPLICED`.
fn changed(mutant: &CandidateMutant) -> Option<(String, String)> {
    if !SPLICED.contains(&mutant.mutator.as_str()) && !crate::php_mutants::swaps(&mutant.mutator) {
        return None;
    }
    let replacement = replaced(mutant);
    if replacement == mutant.replacement {
        // Not written from the original: only the descriptor is known.
        return None;
    }
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (original, replacement) = (flat(&mutant.original), flat(&replacement));
    let (from, to, before, after) = differing(&original, &replacement)?;
    let (before, after) = (if before { "…" } else { "" }, if after { "…" } else { "" });
    let shown = |part: &str| {
        let part = part.trim();
        if part.is_empty() {
            "…".to_owned()
        } else {
            one_line(&format!("{before}{part}{after}"))
        }
    };
    Some((shown(from), shown(to)))
}

/// The class of a character for where a change may be cut: words and
/// operators are not split, anything else may be.
fn class(character: char) -> u8 {
    if character.is_alphanumeric() || matches!(character, '_' | '$') {
        1
    } else if "<>=!&|?+-*/%^~".contains(character) {
        2
    } else {
        0
    }
}

/// The parts of `from` and `to` between their longest shared start and end,
/// each moved out to the nearest place no word or operator is split, and
/// whether they share a start and an end. `None` where they share neither.
fn differing<'t>(from: &'t str, to: &'t str) -> Option<(&'t str, &'t str, bool, bool)> {
    let (a, b) = (
        from.char_indices().collect::<Vec<_>>(),
        to.char_indices().collect::<Vec<_>>(),
    );
    let mut prefix = a
        .iter()
        .zip(&b)
        .take_while(|((_, x), (_, y))| x == y)
        .count();
    let longest = a.len().min(b.len());
    let mut suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(longest - prefix)
        .take_while(|((_, x), (_, y))| x == y)
        .count();
    // A cut between two characters of a class, in either text, splits it.
    let splits = |chars: &[(usize, char)], at: usize| {
        at > 0 && at < chars.len() && {
            let before = class(chars[at - 1].1);
            before != 0 && before == class(chars[at].1)
        }
    };
    while prefix > 0 && (splits(&a, prefix) || splits(&b, prefix)) {
        prefix -= 1;
    }
    while suffix > 0 && (splits(&a, a.len() - suffix) || splits(&b, b.len() - suffix)) {
        suffix -= 1;
    }
    if prefix == 0 && suffix == 0 {
        return None;
    }
    let at = |chars: &[(usize, char)], text: &'t str, index: usize| {
        chars.get(index).map_or(text.len(), |(at, _)| *at)
    };
    Some((
        &from[at(&a, from, prefix)..at(&a, from, a.len() - suffix)],
        &to[at(&b, to, prefix)..at(&b, to, b.len() - suffix)],
        prefix > 0,
        suffix > 0,
    ))
}

/// The start of `text` whose whitespace flattens to more than `ONE_LINE`
/// characters, or all of it: a flattened start of a text is a start of the
/// text flattened, and no more of it is shown.
fn shown_start(text: &str) -> &str {
    let mut flat = 0;
    let mut spaced = false;
    for (at, character) in text.char_indices() {
        if character.is_whitespace() {
            spaced = flat > 0;
            continue;
        }
        flat += 1 + usize::from(spaced);
        spaced = false;
        if flat > ONE_LINE {
            return &text[..at + character.len_utf8()];
        }
    }
    text
}

/// `mutant` with as much of its original as is shown of it, where that is
/// less than all of it: the start of each operand around its operator, or of
/// the whole. `None` where everything shown of the shorter one would not be
/// exactly what is shown of the mutant, as where a replacement is written by
/// parsing the whole original or from its end.
pub(crate) fn abbreviated(mutant: &CandidateMutant) -> Option<CandidateMutant> {
    let (original, operator) = match &mutant.operator {
        Some(operator) => {
            let end = operator.at + operator.text.len();
            let left = shown_start(mutant.original.get(..operator.at)?);
            let written = mutant.original.get(operator.at..end)?;
            // `end` ends `written`, so it is a place in the original.
            let right = shown_start(&mutant.original[end..]);
            let operator = crate::js_mutant_links::MutantOperator {
                text: operator.text.clone(),
                at: left.len(),
            };
            (format!("{left}{written}{right}"), Some(operator))
        }
        None => (shown_start(&mutant.original).to_owned(), None),
    };
    if original.len() >= mutant.original.len() {
        return None;
    }
    let shorter = CandidateMutant {
        original,
        operator,
        ..mutant.clone()
    };
    (shown(&shorter) == shown(mutant)).then_some(shorter)
}

/// The code with the mutant in place, where it is simply written from the
/// original and the descriptor; otherwise the descriptor.
fn replaced(mutant: &CandidateMutant) -> String {
    let original = mutant.original.as_str();
    let descriptor = mutant.replacement.as_str();
    let spliced = |at: usize, length: usize, with: &str| {
        Some(format!(
            "{}{with}{}",
            original.get(..at)?,
            original.get(at + length..)?
        ))
    };
    let swapped = || {
        let operator = mutant.operator.as_ref()?;
        spliced(operator.at, operator.text.len(), descriptor)
    };
    let text = match mutant.mutator.as_str() {
        "ArithmeticOperator" | "EqualityOperator" | "LogicalOperator" | "AssignmentOperator"
        | "BinaryOperator" => swapped(),
        mutator if crate::php_mutants::swaps(mutator) => swapped(),
        "UpdateOperator" => ["++", "--"]
            .into_iter()
            .find_map(|operator| original.find(operator))
            .and_then(|at| spliced(at, 2, descriptor)),
        "UnaryOperator" => match descriptor {
            "removed" => original.get(1..).map(str::to_owned),
            operator => spliced(0, 1, operator),
        },
        "BooleanLiteral" => match descriptor {
            "removed" => original.strip_prefix('!').map(str::to_owned),
            literal => Some(literal.to_owned()),
        },
        "ConditionalExpression" if matches!(descriptor, "true" | "false") => {
            Some(descriptor.to_owned())
        }
        "StringLiteral" => Some(match descriptor {
            "empty" => "\"\"".to_owned(),
            text => format!("\"{text}\""),
        }),
        "MethodExpression" => crate::js_mutants::method_replaced(original, descriptor),
        "OptionalChaining" => {
            let (from, to) = match descriptor {
                "()" => ("?.(".to_owned(), "(".to_owned()),
                "[]" => ("?.[".to_owned(), "[".to_owned()),
                name => (format!("?{name}"), name.to_owned()),
            };
            original
                .rfind(&from)
                .and_then(|at| spliced(at, from.len(), &to))
        }
        "ArrowFunction" => Some("() => undefined".to_owned()),
        "BlockStatement" | "ObjectLiteral" => Some("{}".to_owned()),
        "ArrayDeclaration" => Some(descriptor.to_owned()),
        // The literal with the mutated pattern and its own flags, or the
        // string `new RegExp` is given.
        "Regex" => Some(
            match original
                .strip_prefix('/')
                .and_then(|literal| literal.rfind('/'))
            {
                Some(end) => format!("/{descriptor}{}", &original[end + 1..]),
                None => format!("{descriptor:?}"),
            },
        ),
        _ => None,
    };
    text.unwrap_or_else(|| descriptor.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js_mutant_links::{ArrowLink, BranchLink, ChainLink, DecisionLink, MutantOperator};

    /// Every test's snapshots and records are observed together, and only
    /// what a process outside the test process recorded, without saying it
    /// records values, is a server hit.
    #[test]
    fn observations_are_every_snapshot_and_record_and_a_server_s_hits() {
        use crate::coverage_report::{
            ComparisonSnapshot, DecisionSnapshot, LogicalSnapshot, LogicalVector, RuntimeEvent,
            RuntimeSnapshot, ServerRecord,
        };
        let vector = |values: Vec<Option<bool>>, outcome: bool| McdcVector { values, outcome };
        let record = |kind: &str, id: &str, vector: Option<McdcVector>| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector,
                id: Some(id.into()),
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
        let raw = |runtime: RuntimeSnapshot, browser: Vec<RuntimeSnapshot>, server| {
            let mut raw: RawTestResult = serde_json::from_value(serde_json::json!({
                "test": "t", "provenance": {"runner": "r", "kind": "unit", "source": "s"}
            }))
            .unwrap();
            raw.runtime = vec![runtime];
            raw.browser = browser;
            raw.server = server;
            raw
        };
        let unit = RuntimeSnapshot {
            hits: vec!["s".into()].into(),
            decisions: vec![DecisionSnapshot {
                id: "d".into(),
                vectors: vec![vector(vec![Some(true)], true)],
            }],
            events: vec![RuntimeEvent {
                event_type: "decision".into(),
                id: "d".into(),
                vector: Some(vector(vec![Some(false)], false)),
                timestamp_ms: 0,
                phase_id: None,
                environment: "server".into(),
            }],
            logicals: vec![LogicalSnapshot {
                id: "b".into(),
                vectors: vec![LogicalVector {
                    right: true,
                    truthy: false,
                }],
            }],
            comparisons: vec![ComparisonSnapshot {
                id: "c".into(),
                outcomes: vec!["lt".into()],
            }],
            phase_id: None,
        };
        let page = RuntimeSnapshot {
            events: vec![RuntimeEvent {
                event_type: "hit".into(),
                id: "page".into(),
                vector: None,
                timestamp_ms: 0,
                phase_id: None,
                environment: "browser".into(),
            }],
            comparisons: vec![ComparisonSnapshot {
                id: "c".into(),
                outcomes: vec!["eq".into()],
            }],
            ..RuntimeSnapshot::default()
        };
        // A process that records values says so: its values are in the
        // test's snapshot, and its silence is a snapshot's.
        let valued = RuntimeSnapshot {
            comparisons: vec![ComparisonSnapshot {
                id: "c".into(),
                outcomes: vec!["gt".into()],
            }],
            ..RuntimeSnapshot::default()
        };
        let observed = observations(&[
            raw(unit.clone(), vec![page], vec![]),
            raw(
                unit,
                vec![],
                vec![
                    record("hit", "served", None),
                    record("decision", "d", Some(vector(vec![Some(true)], true))),
                ],
            ),
            raw(
                valued,
                vec![],
                vec![
                    record(SERVER_VALUES_RECORD, "", None),
                    record("hit", "valued", None),
                ],
            ),
        ]);
        let sorted = |set: &HashSet<String>| {
            let mut values = set.iter().cloned().collect::<Vec<_>>();
            values.sort();
            values
        };
        assert_eq!(sorted(&observed.hits), ["page", "s", "served", "valued"]);
        assert_eq!(sorted(&observed.server_hits), ["served"]);
        let mut vectors = observed.decisions["d"].clone();
        vectors.sort();
        assert_eq!(
            vectors,
            [(vec![Some(false)], false), (vec![Some(true)], true)]
        );
        assert_eq!(observed.logicals["b"], HashSet::from([(true, false)]));
        assert_eq!(sorted(&observed.comparisons["c"]), ["eq", "gt", "lt"]);
    }

    /// A mutant's code with it in place, where that is simply written.
    #[test]
    fn a_replacement_is_written_from_the_original_where_it_can_be() {
        let cases = [
            (operated("EqualityOperator", "<=", "a < b", "<"), "a <= b"),
            (operated("LogicalOperator", "||", "a && b", "&&"), "a || b"),
            // PHP's, which names no operator where it changes none.
            (operated("LessThan", "<=", "$a < 1", "<"), "$a <= 1"),
            (mutant("Assignment", "=", "$a"), "="),
            (mutant("UpdateOperator", "--", "i++"), "i--"),
            (mutant("UnaryOperator", "+", "-x"), "+x"),
            (mutant("UnaryOperator", "removed", "~x"), "x"),
            (mutant("BooleanLiteral", "removed", "!ok"), "ok"),
            (mutant("BooleanLiteral", "false", "true"), "false"),
            (mutant("ConditionalExpression", "true", "a > b"), "true"),
            (
                mutant("ConditionalExpression", "empty", "case 1: x();"),
                "empty",
            ),
            (mutant("StringLiteral", "empty", "\"a\""), "\"\""),
            (
                mutant("StringLiteral", "Stryker was here!", "\"\""),
                "\"Stryker was here!\"",
            ),
            (mutant("MethodExpression", "removed", "name.trim()"), "name"),
            (
                mutant("MethodExpression", "endsWith", "s.startsWith(\"a.b(\")"),
                "s.endsWith(\"a.b(\")",
            ),
            (
                mutant("OptionalChaining", ".name", "a?.b?.name"),
                "a?.b.name",
            ),
            (mutant("OptionalChaining", "()", "f?.()"), "f()"),
            (mutant("OptionalChaining", "[]", "a?.[k]"), "a[k]"),
            (
                mutant("ArrowFunction", "undefined", "() => 1"),
                "() => undefined",
            ),
            (mutant("BlockStatement", "{}", "{ x(); }"), "{}"),
            (mutant("ArrayDeclaration", "[]", "[1, 2]"), "[]"),
            (mutant("CallExpression", "empty", "x();"), "empty"),
            (mutant("Regex", "a", "/^a/gu"), "/a/gu"),
            (mutant("Regex", "\\D", "\"\\\\d\""), "\"\\\\D\""),
        ];
        for (mutant, written) in cases {
            assert_eq!(replaced(&mutant), written, "{}", mutant.id);
        }
        assert_eq!(one_line("{\n  a();\n  b();\n}"), "{ a(); b(); }");
        assert_eq!(one_line(&"x".repeat(200)).chars().count(), 120);
    }

    /// What a mutant changes, without what it shares with the original.
    #[test]
    fn the_part_a_mutant_changes_is_cut_from_what_it_shares() {
        let chain = "candidates\n    .filter((c) => c.ready)\n    .slice(0, maxUsers)";
        let slice = mutant("MethodExpression", "removed", chain);
        assert_eq!(
            changed(&slice),
            Some(("….slice(0, maxUsers)".into(), "…".into()))
        );
        // Two mutants of one chain, which start at the same place, differ.
        let filter = mutant(
            "MethodExpression",
            "removed",
            "candidates\n    .filter((c) => c.ready)",
        );
        assert_eq!(
            changed(&filter),
            Some(("….filter((c) => c.ready)".into(), "…".into()))
        );
        let renamed = mutant("MethodExpression", "endsWith", "s.trim().startsWith(p)");
        assert_eq!(
            changed(&renamed),
            Some(("…startsWith…".into(), "…endsWith…".into()))
        );
        // An operator is not split: `<` becomes `<=`, not `` becomes `=`.
        let boundary = operated("EqualityOperator", "<=", "a < b", "<");
        assert_eq!(changed(&boundary), Some(("…<…".into(), "…<=…".into())));
        let flipped = operated("EqualityOperator", ">", "a >= b", ">=");
        assert_eq!(changed(&flipped), Some(("…>=…".into(), "…>…".into())));
        // A replacement written whole, or only named, has no part; nor has
        // an optional link, whose `?` alone would be the part.
        for whole in [
            mutant("OptionalChaining", ".name", "a?.b?.name"),
            mutant("BlockStatement", "{}", "{ x(); }"),
            mutant("ConditionalExpression", "true", "a > b"),
            mutant("EqualityOperator", "<=", "a < b"),
        ] {
            assert_eq!(changed(&whole), None, "{}", whole.id);
        }
    }

    /// A mutant a static rule shows equivalent is equivalent whatever ran.
    #[test]
    fn an_equivalent_mutant_is_decided_before_reach() {
        let guarded = CandidateMutant {
            equivalent: Some(crate::js_mutant_links::StaticNote {
                rule: "zero-guarded".into(),
                reason: "only 0 tells them apart".into(),
            }),
            ..operated("EqualityOperator", ">=", "n > 0", ">")
        };
        for observations in [Observations::default(), ran()] {
            let (status, reason) = verdict(&guarded, &observations);
            assert_eq!(
                (status, reason.code, reason.sentence.as_str()),
                (
                    Status::Equivalent,
                    "zero-guarded",
                    "only 0 tells them apart"
                )
            );
        }
        // Even where a server process ran it without values.
        let mut server = ran();
        server.server_hits.insert("s".into());
        assert_eq!(verdict(&guarded, &server).0, Status::Equivalent);
        let newer = CandidateMutant {
            equivalent: Some(crate::js_mutant_links::StaticNote {
                rule: "a-later-rule".into(),
                reason: "r".into(),
            }),
            ..guarded.clone()
        };
        assert_eq!(verdict(&newer, &ran()).1.code, "static");
        // A hint changes nothing.
        let clock = CandidateMutant {
            equivalent: None,
            untestable: Some(crate::js_mutant_links::StaticNote {
                rule: "clock".into(),
                reason: "reads the clock".into(),
            }),
            ..guarded
        };
        assert_ne!(verdict(&clock, &ran()).0, Status::Equivalent);
    }

    /// A mutant of `original` on line 1, in statement `s` of function `f`.
    fn mutant(mutator: &str, replacement: &str, original: &str) -> CandidateMutant {
        let end = original.len() as u32 + 1;
        CandidateMutant {
            log_only: false,
            id: format!("a.ts:1:1-1:{end}:{mutator}:{replacement}"),
            mutator: mutator.into(),
            replacement: replacement.into(),
            start: (1, 1),
            end: (1, end),
            original: original.into(),
            operator: None,
            value_used: false,
            effects: false,
            statement: Some("s".into()),
            function: Some("f".into()),
            decision: None,
            branch: None,
            chain: None,
            compare: None,
            probe: None,
            arrow: None,
            equivalent: None,
            untestable: None,
            reads: None,
            used_in: None,
            statement_inside: false,
            is_static: false,
            unplaceable: None,
        }
    }

    /// The same, with its operator: the first occurrence of `operator`.
    fn operated(
        mutator: &str,
        replacement: &str,
        original: &str,
        operator: &str,
    ) -> CandidateMutant {
        CandidateMutant {
            operator: Some(MutantOperator {
                text: operator.into(),
                at: original.find(&format!(" {operator} ")).unwrap() + 1,
            }),
            ..mutant(mutator, replacement, original)
        }
    }

    fn decided(id: &str, condition: Option<usize>, prefix: Option<usize>) -> Option<DecisionLink> {
        Some(DecisionLink {
            id: id.into(),
            condition,
            prefix,
        })
    }

    fn selection(role: BranchRole, operator: &str) -> Option<BranchLink> {
        Some(BranchLink {
            id: "b".into(),
            role,
            operator: operator.into(),
        })
    }

    /// The statement and function ran.
    fn ran() -> Observations {
        let mut observations = Observations::default();
        observations.hits.extend(["s".to_owned(), "f".to_owned()]);
        observations
    }

    fn with_vectors(vectors: &[(&[Option<bool>], bool)]) -> Observations {
        let mut observations = ran();
        observations.decisions.insert(
            "d".into(),
            vectors
                .iter()
                .map(|(values, outcome)| (values.to_vec(), *outcome))
                .collect(),
        );
        observations
    }

    fn with_outcomes(site: &str, outcomes: &[&str]) -> Observations {
        let mut observations = ran();
        observations.comparisons.insert(
            site.into(),
            outcomes
                .iter()
                .map(|outcome| (*outcome).to_owned())
                .collect(),
        );
        observations
    }

    fn with_logicals(outcomes: &[(bool, bool)]) -> Observations {
        let mut observations = ran();
        observations
            .logicals
            .insert("b".into(), outcomes.iter().copied().collect());
        observations
    }

    #[track_caller]
    fn expect(mutant: &CandidateMutant, observations: &Observations, status: Status, code: &str) {
        let (found, reason) = verdict(mutant, observations);
        assert_eq!((found, reason.code), (status, code), "{reason:?}");
    }

    const NOT_REACHED: Status = Status::NotReached;
    const NOT_INFECTED: Status = Status::NotInfected;
    const UNKNOWN: Status = Status::Unknown;

    #[test]
    fn csharp_reaches_a_fallback_only_when_the_left_side_was_null() {
        let mut literal = mutant("StringLiteral", "empty", r#""default""#);
        literal.branch = Some(BranchLink {
            id: "csharp:logical-value:site".into(),
            role: BranchRole::Right,
            operator: "??".into(),
        });
        let mut records = ran();
        expect(&literal, &records, NOT_REACHED, "fallback-not-run");
        records
            .hits
            .insert("csharp:logical-value:site:value".into());
        expect(&literal, &records, NOT_REACHED, "fallback-not-run");
        records.hits.insert("csharp:logical-value:site:null".into());
        expect(&literal, &records, INFECTED, "reached");
        let mut condition = mutant("ConditionalExpression", "true", "a > b");
        condition.branch = literal.branch;
        expect(&condition, &records, UNKNOWN, "no-record");
    }

    #[test]
    fn reach_comes_from_the_statement_and_the_function() {
        let literal = mutant("StringLiteral", "empty", "\"x\"");
        expect(&literal, &ran(), INFECTED, "reached");
        expect(
            &literal,
            &Observations::default(),
            NOT_REACHED,
            "statement-not-run",
        );
        // A concise arrow's statement ran when the arrow was made; the arrow
        // itself never ran.
        let mut only_statement = Observations::default();
        only_statement.hits.insert("s".into());
        expect(&literal, &only_statement, NOT_REACHED, "function-not-run");
        let outside = CandidateMutant {
            statement: None,
            ..literal.clone()
        };
        expect(&outside, &ran(), UNKNOWN, "no-statement-point");
        for mutator in [
            "BooleanLiteral",
            "ArrayDeclaration",
            "ObjectLiteral",
            "UpdateOperator",
            "Regex",
        ] {
            expect(&mutant(mutator, "x", "x"), &ran(), INFECTED, "reached");
        }
        expect(
            &mutant("UnaryOperator", "-", "+a"),
            &ran(),
            UNKNOWN,
            "no-rule",
        );
        // Another language's mutator with no rule of its own is decided by
        // its probe, where it has one: the values it saw side by side.
        let probed = CandidateMutant {
            probe: Some("src/a.py:1:5-1:10#value".into()),
            ..mutant("AugmentedAssignment", "-=", "x += 1")
        };
        let saw = |outcomes: &[&str]| {
            let mut seen = ran();
            seen.comparisons.insert(
                "src/a.py:1:5-1:10#value".into(),
                outcomes
                    .iter()
                    .map(|outcome| (*outcome).to_owned())
                    .collect(),
            );
            seen
        };
        expect(
            &probed,
            &saw(&["same", "differs"]),
            INFECTED,
            "replacement-differs",
        );
        expect(&probed, &saw(&["same"]), NOT_INFECTED, "replacement-same");
        expect(&probed, &ran(), NOT_REACHED, "not-evaluated");
    }

    /// cargo-mutants' mutants, read from reach, a guard's outcomes and the
    /// value probes `rust_value_probes` places.
    #[test]
    fn rust_mutants_are_decided_by_their_probes_and_otherwise_by_reach() {
        let with =
            |mutant: CandidateMutant, probe: Option<&str>, compare: Option<&str>| CandidateMutant {
                probe: probe.map(str::to_owned),
                compare: compare.map(str::to_owned),
                ..mutant
            };
        // Without a probe: a function emptied ran, a value it returns is
        // unknown, an arm selected, a guard's outcomes, `==` negated.
        expect(
            &mutant("FnValue", "()", "{ f() }"),
            &ran(),
            PROXY,
            "function-ran",
        );
        expect(
            &mutant("FnValue", "0", "{ 1 }"),
            &ran(),
            UNKNOWN,
            "no-return-probe",
        );
        expect(
            &mutant("MatchArm", "removed", "A => 1"),
            &ran(),
            PROXY,
            "arm-selected",
        );
        let guard = mutant("MatchArmGuard", "true", "x > 1");
        expect(&guard, &ran(), UNKNOWN, "no-decision");
        let guard = CandidateMutant {
            decision: decided("d", None, None),
            ..guard
        };
        expect(&guard, &ran(), NOT_REACHED, "guard-not-evaluated");
        expect(
            &guard,
            &with_vectors(&[(&[Some(false)], false)]),
            INFECTED,
            "guard-differs",
        );
        expect(
            &guard,
            &with_vectors(&[(&[Some(true)], true)]),
            NOT_INFECTED,
            "guard-always-same",
        );
        let negated = operated("BinaryOperator", "!=", "a == b", "==");
        expect(&negated, &ran(), INFECTED, "comparison-evaluated");
        expect(
            &operated("BinaryOperator", "-", "a + b", "+"),
            &ran(),
            UNKNOWN,
            "no-operand-probe",
        );
        expect(
            &mutant("StructField", "removed", "a: 1"),
            &ran(),
            UNKNOWN,
            "no-field-probe",
        );

        // A comparison site: each evaluation's relation, the original's
        // value against the replacement's.
        let less = with(
            operated("BinaryOperator", "<=", "a < b", "<"),
            None,
            Some("c"),
        );
        expect(&less, &ran(), NOT_REACHED, "comparison-not-evaluated");
        expect(
            &less,
            &with_outcomes("c", &["lt", "eq"]),
            INFECTED,
            "comparison-differs",
        );
        expect(
            &less,
            &with_outcomes("c", &["lt", "gt"]),
            NOT_INFECTED,
            "comparison-same",
        );
        expect(
            &less,
            &with_outcomes("c", &["lt", "other"]),
            UNKNOWN,
            "non-primitive-operands",
        );
        // NaN: `==` false, `!=` true.
        let equal = with(
            operated("BinaryOperator", "!=", "a == b", "=="),
            None,
            Some("c"),
        );
        expect(
            &equal,
            &with_outcomes("c", &["unordered"]),
            INFECTED,
            "comparison-differs",
        );
        expect(
            &equal,
            &with_outcomes("c", &["eq"]),
            INFECTED,
            "comparison-differs",
        );

        // A negation removed, read through its operand's probe.
        let negative = with(mutant("UnaryOperator", "removed", "-x"), Some("p"), None);
        expect(
            &negative,
            &with_outcomes("p", &["nonzero"]),
            INFECTED,
            "replacement-differs",
        );
        expect(
            &negative,
            &with_outcomes("p", &["zero"]),
            NOT_INFECTED,
            "replacement-same",
        );
        expect(
            &negative,
            &with_outcomes("p", &["unknown"]),
            UNKNOWN,
            "non-primitive-operands",
        );
        expect(&negative, &ran(), NOT_REACHED, "not-evaluated");

        // A function's value replaced: a return of another class infects;
        // one of the same, an unknown one, or a replacement no class holds
        // proves nothing.
        for (replacement, returned) in [("true", "0"), ("0", "1"), ("-1.0", "1"), ("1.0", "-1")] {
            let value = with(mutant("FnValue", replacement, "{ g() }"), Some("p"), None);
            expect(
                &value,
                &with_outcomes("p", &[returned]),
                INFECTED,
                "returned-other",
            );
            expect(
                &value,
                &with_outcomes("p", &[replacement_class(replacement), "unknown"]),
                UNKNOWN,
                "returned-same",
            );
        }
        let other = with(
            mutant("FnValue", "Default::default()", "{ g() }"),
            Some("p"),
            None,
        );
        expect(
            &other,
            &with_outcomes("p", &["1"]),
            UNKNOWN,
            "returned-same",
        );
        let unrecorded = with(mutant("FnValue", "true", "{ g() }"), Some("p"), None);
        expect(&unrecorded, &ran(), UNKNOWN, "returned-same");
    }

    /// The class a function's replacement value is recorded under.
    fn replacement_class(replacement: &str) -> &'static str {
        match replacement {
            "true" | "1.0" => "1",
            "0" => "0",
            _ => "-1",
        }
    }

    #[test]
    fn removed_blocks_and_calls_are_infected_by_proxy() {
        let call = mutant("CallExpression", "empty", "f();");
        expect(&call, &ran(), PROXY, "statement-ran");
        // A function body is in no statement: its function decides.
        let body = CandidateMutant {
            statement: None,
            ..mutant("BlockStatement", "{}", "{ f(); }")
        };
        expect(&body, &ran(), PROXY, "function-ran");
        expect(
            &body,
            &Observations::default(),
            NOT_REACHED,
            "function-not-run",
        );
        let nowhere = CandidateMutant {
            function: None,
            ..body
        };
        expect(&nowhere, &ran(), UNKNOWN, "no-point");
    }

    #[test]
    fn a_boundary_needs_equal_operands() {
        let boundary = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", "<=", "a < b", "<")
        };
        expect(
            &boundary,
            &with_outcomes("c", &["lt", "eq"]),
            INFECTED,
            "operands-equal",
        );
        let (status, reason) = verdict(&boundary, &with_outcomes("c", &["lt", "gt"]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(reason.sentence, "`a` never equal to `b`");
        // NaN is unequal to everything: `a < b` and `a <= b` are both false.
        expect(
            &boundary,
            &with_outcomes("c", &["unordered"]),
            NOT_INFECTED,
            "operands-never-equal",
        );
        expect(
            &boundary,
            &with_outcomes("c", &["lt", "other"]),
            UNKNOWN,
            "non-primitive-operands",
        );
        expect(&boundary, &ran(), NOT_REACHED, "comparison-not-evaluated");
        // A Python comparison is no longer probed once a test's mutant
        // infected it: its silence is unknown.
        let python_boundary = CandidateMutant {
            compare: Some("m.py:2:12".into()),
            ..boundary.clone()
        };
        expect(&python_boundary, &ran(), UNKNOWN, "value-not-recorded");
        let unprobed = CandidateMutant {
            compare: None,
            ..boundary
        };
        expect(
            &unprobed,
            &with_outcomes("c", &["eq"]),
            UNKNOWN,
            "no-comparison-probe",
        );
    }

    #[test]
    fn a_negated_comparison_differs_wherever_it_runs_on_ordered_operands() {
        let negated = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", ">=", "a < b", "<")
        };
        expect(
            &negated,
            &with_outcomes("c", &["gt"]),
            INFECTED,
            "comparison-evaluated",
        );
        expect(
            &negated,
            &with_outcomes("c", &["unordered"]),
            NOT_INFECTED,
            "operands-never-ordered",
        );
        expect(
            &negated,
            &with_outcomes("c", &["other"]),
            UNKNOWN,
            "non-primitive-operands",
        );
        expect(&negated, &ran(), NOT_REACHED, "comparison-not-evaluated");
        let python_negated = CandidateMutant {
            compare: Some("m.py:2:12".into()),
            ..negated.clone()
        };
        expect(&python_negated, &ran(), UNKNOWN, "value-not-recorded");
        // An equality's value recorded where it is a value.
        let equality = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", "!==", "a === b", "===")
        };
        expect(
            &equality,
            &with_outcomes("c", &["false"]),
            INFECTED,
            "comparison-evaluated",
        );
        // Without a probe, the decision says whether it ran.
        let condition = CandidateMutant {
            decision: decided("d", Some(1), None),
            ..operated("EqualityOperator", "!==", "a === b", "===")
        };
        expect(
            &condition,
            &with_vectors(&[(&[Some(true), Some(false)], false)]),
            INFECTED,
            "condition-evaluated",
        );
        expect(
            &condition,
            &with_vectors(&[(&[Some(false), None], false)]),
            NOT_REACHED,
            "condition-not-evaluated",
        );
        let whole = CandidateMutant {
            decision: decided("d", None, None),
            ..condition.clone()
        };
        expect(
            &whole,
            &with_vectors(&[(&[Some(true)], true)]),
            INFECTED,
            "decision-evaluated",
        );
        expect(&whole, &ran(), NOT_REACHED, "decision-not-evaluated");
        let elsewhere = operated("EqualityOperator", "!==", "a === b", "===");
        expect(&elsewhere, &ran(), INFECTED, "statement-ran");
    }

    #[test]
    fn a_forced_decision_condition_or_prefix_needs_the_other_value() {
        let whole = CandidateMutant {
            decision: decided("d", None, None),
            ..mutant("ConditionalExpression", "true", "a && b")
        };
        expect(
            &whole,
            &with_vectors(&[
                (&[Some(true), Some(true)], true),
                (&[Some(false), None], false),
            ]),
            INFECTED,
            "opposite-value",
        );
        let (status, reason) = verdict(&whole, &with_vectors(&[(&[Some(true), Some(true)], true)]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(reason.sentence, "decision always true");
        expect(&whole, &ran(), NOT_REACHED, "decision-not-evaluated");

        let condition = CandidateMutant {
            decision: decided("d", Some(1), None),
            ..mutant("ConditionalExpression", "true", "b")
        };
        // Where `a` was false, `b` never ran: the mutant changed nothing.
        expect(
            &condition,
            &with_vectors(&[
                (&[Some(false), None], false),
                (&[Some(true), Some(true)], true),
            ]),
            NOT_INFECTED,
            "condition-always",
        );
        expect(
            &condition,
            &with_vectors(&[(&[Some(true), Some(false)], false)]),
            INFECTED,
            "opposite-value",
        );
        expect(
            &condition,
            &with_vectors(&[(&[Some(false), None], false)]),
            NOT_REACHED,
            "condition-not-evaluated",
        );

        // `(a || b) && c`: the prefix is the last of its conditions run.
        let prefix = CandidateMutant {
            decision: decided("d", None, Some(2)),
            ..mutant("ConditionalExpression", "true", "a || b")
        };
        expect(
            &prefix,
            &with_vectors(&[
                (&[Some(true), None, Some(true)], true),
                (&[Some(false), Some(true), Some(false)], false),
            ]),
            NOT_INFECTED,
            "conditions-always",
        );
        expect(
            &prefix,
            &with_vectors(&[(&[Some(false), Some(false), None], false)]),
            INFECTED,
            "opposite-value",
        );
        // A vector that recorded neither condition cannot say.
        expect(
            &prefix,
            &with_vectors(&[(&[None, None, Some(true)], true)]),
            UNKNOWN,
            "short-circuited",
        );
    }

    #[test]
    fn a_truthiness_that_agrees_does_not_decide_a_value_that_is_used() {
        let kept = CandidateMutant {
            decision: decided("d", None, None),
            value_used: true,
            ..mutant("ConditionalExpression", "true", "a && b")
        };
        expect(
            &kept,
            &with_vectors(&[(&[Some(true), Some(true)], true)]),
            UNKNOWN,
            "value-used",
        );
        expect(
            &kept,
            &with_vectors(&[(&[Some(false), None], false)]),
            INFECTED,
            "opposite-value",
        );
    }

    #[test]
    fn a_forced_comparison_used_as_a_value_reads_its_probe() {
        let equality = CandidateMutant {
            compare: Some("c".into()),
            ..operated("ConditionalExpression", "false", "a === b", "===")
        };
        expect(
            &equality,
            &with_outcomes("c", &["true"]),
            INFECTED,
            "opposite-value",
        );
        let (status, reason) = verdict(&equality, &with_outcomes("c", &["false"]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(reason.sentence, "`a === b` always false");
        let relational = CandidateMutant {
            compare: Some("c".into()),
            ..operated("ConditionalExpression", "false", "a <= b", "<=")
        };
        expect(
            &relational,
            &with_outcomes("c", &["eq"]),
            INFECTED,
            "opposite-value",
        );
        // NaN makes every relational comparison false.
        expect(
            &relational,
            &with_outcomes("c", &["gt", "unordered"]),
            NOT_INFECTED,
            "comparison-always",
        );
        expect(
            &relational,
            &with_outcomes("c", &["other"]),
            UNKNOWN,
            "non-primitive-operands",
        );
        expect(&relational, &ran(), NOT_REACHED, "comparison-not-evaluated");
        expect(
            &mutant("ConditionalExpression", "true", "a > b"),
            &ran(),
            UNKNOWN,
            "no-record",
        );
        expect(
            &mutant("ConditionalExpression", "empty", "case 1: f();"),
            &ran(),
            UNKNOWN,
            "other-form",
        );
    }

    #[test]
    fn a_forced_logical_value_or_operand_reads_its_selection() {
        let value = CandidateMutant {
            branch: selection(BranchRole::Value, "&&"),
            ..mutant("ConditionalExpression", "true", "a > 0 && b > 0")
        };
        expect(
            &value,
            &with_logicals(&[(false, false)]),
            INFECTED,
            "opposite-value",
        );
        expect(
            &value,
            &with_logicals(&[(true, true)]),
            NOT_INFECTED,
            "operand-always",
        );
        expect(&value, &ran(), NOT_REACHED, "selection-not-evaluated");
        let kept = CandidateMutant {
            value_used: true,
            ..value
        };
        expect(
            &kept,
            &with_logicals(&[(true, true)]),
            UNKNOWN,
            "value-used",
        );

        // `a > 0 && x`: the left operand was truthy whenever the right ran.
        let left = CandidateMutant {
            branch: selection(BranchRole::Left, "&&"),
            ..mutant("ConditionalExpression", "true", "a > 0")
        };
        expect(
            &left,
            &with_logicals(&[(true, false), (true, true)]),
            NOT_INFECTED,
            "operand-always",
        );
        expect(
            &left,
            &with_logicals(&[(false, false)]),
            INFECTED,
            "opposite-value",
        );
        let left_of_or = CandidateMutant {
            branch: selection(BranchRole::Left, "||"),
            ..mutant("ConditionalExpression", "false", "a > 0")
        };
        expect(
            &left_of_or,
            &with_logicals(&[(true, true)]),
            NOT_INFECTED,
            "operand-always",
        );
        expect(
            &left_of_or,
            &with_logicals(&[(false, true)]),
            INFECTED,
            "opposite-value",
        );
        // `x ?? (a > 0)`: the left side's truthiness is known too.
        let coalesced = CandidateMutant {
            branch: selection(BranchRole::Left, "??"),
            ..mutant("ConditionalExpression", "true", "a > 0")
        };
        expect(
            &coalesced,
            &with_logicals(&[(true, true)]),
            INFECTED,
            "opposite-value",
        );

        let right = CandidateMutant {
            branch: selection(BranchRole::Right, "??"),
            ..mutant("ConditionalExpression", "true", "a > 0")
        };
        expect(
            &right,
            &with_logicals(&[(true, true), (false, false)]),
            NOT_INFECTED,
            "operand-always",
        );
        expect(
            &right,
            &with_logicals(&[(true, false)]),
            INFECTED,
            "opposite-value",
        );
        // The right side never ran: neither did the mutant.
        expect(
            &right,
            &with_logicals(&[(false, true)]),
            NOT_REACHED,
            "operand-not-evaluated",
        );
    }

    #[test]
    fn an_optional_link_is_infected_by_a_nullish_receiver() {
        let link = CandidateMutant {
            chain: Some(ChainLink {
                id: "o".into(),
                earlier: vec!["e".into()],
            }),
            ..mutant("OptionalChaining", ".b", "x?.a?.b")
        };
        let hits = |ids: &[&str]| {
            let mut observations = ran();
            observations
                .hits
                .extend(ids.iter().map(|id| (*id).to_owned()));
            observations
        };
        expect(
            &link,
            &hits(&["o:short", "o:continued"]),
            INFECTED,
            "nullish-seen",
        );
        let (status, reason) = verdict(&link, &hits(&["o:continued"]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(
            reason.sentence,
            "the receiver of `.b` in `x?.a?.b` never null or undefined"
        );
        expect(
            &link,
            &hits(&["e:short"]),
            NOT_INFECTED,
            "earlier-link-nullish",
        );
        expect(
            &link,
            &hits(&["e:continued"]),
            NOT_REACHED,
            "chain-not-evaluated",
        );
        let unlinked = mutant("OptionalChaining", ".b", "x?.b");
        expect(&unlinked, &ran(), UNKNOWN, "no-chain-point");
        // Hits are recorded in a server process too: nothing to downgrade.
        let mut server = hits(&["o:continued"]);
        server.server_hits.insert("s".into());
        expect(&link, &server, NOT_INFECTED, "never-nullish");
    }

    #[test]
    fn two_conditions_swap_their_operator_where_they_differ() {
        let swapped = CandidateMutant {
            decision: decided("d", None, None),
            ..operated("LogicalOperator", "||", "a && b", "&&")
        };
        expect(
            &swapped,
            &with_vectors(&[(&[Some(true), Some(false)], false)]),
            INFECTED,
            "operands-differ",
        );
        let (status, reason) = verdict(
            &swapped,
            &with_vectors(&[(&[Some(true), Some(true)], true)]),
        );
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(
            reason.sentence,
            "`a` and `b` never one true and the other false"
        );
        // `a` false: the original never ran `b`, the mutant would have.
        expect(
            &swapped,
            &with_vectors(&[
                (&[Some(false), None], false),
                (&[Some(true), Some(true)], true),
            ]),
            UNKNOWN,
            "short-circuited",
        );
        expect(&swapped, &ran(), NOT_REACHED, "decision-not-evaluated");
        let kept = CandidateMutant {
            value_used: true,
            ..swapped.clone()
        };
        expect(
            &kept,
            &with_vectors(&[(&[Some(true), Some(true)], true)]),
            UNKNOWN,
            "value-used",
        );
        // The first two of more conditions.
        let prefix = CandidateMutant {
            decision: decided("d", None, Some(2)),
            ..swapped.clone()
        };
        expect(
            &prefix,
            &with_vectors(&[(&[Some(false), Some(true), Some(true)], true)]),
            INFECTED,
            "operands-differ",
        );
        // The whole of three conditions is no pair.
        expect(
            &swapped,
            &with_vectors(&[(&[Some(true), Some(true), Some(true)], true)]),
            UNKNOWN,
            "no-selection-point",
        );
    }

    #[test]
    fn a_swapped_logical_value_follows_its_outcomes() {
        let case = |operator: &str, replacement: &str| CandidateMutant {
            branch: selection(BranchRole::Value, operator),
            ..operated(
                "LogicalOperator",
                replacement,
                &format!("a {operator} b"),
                operator,
            )
        };
        let and = case("&&", "||");
        expect(
            &and,
            &with_logicals(&[(true, false)]),
            INFECTED,
            "operators-differ",
        );
        expect(
            &and,
            &with_logicals(&[(true, true), (false, false)]),
            UNKNOWN,
            "not-decisive",
        );
        expect(&and, &ran(), NOT_REACHED, "selection-not-evaluated");
        let or = case("||", "&&");
        expect(
            &or,
            &with_logicals(&[(true, true)]),
            INFECTED,
            "operators-differ",
        );
        expect(
            &or,
            &with_logicals(&[(false, true)]),
            UNKNOWN,
            "not-decisive",
        );
        let coalesce = case("??", "&&");
        expect(
            &coalesce,
            &with_logicals(&[(false, false)]),
            NOT_INFECTED,
            "same-value",
        );
        expect(
            &coalesce,
            &with_logicals(&[(true, true)]),
            INFECTED,
            "operators-differ",
        );
        expect(
            &coalesce,
            &with_logicals(&[(false, false), (false, true)]),
            UNKNOWN,
            "not-decisive",
        );
        expect(
            &operated("LogicalOperator", "||", "a && b", "&&"),
            &ran(),
            UNKNOWN,
            "no-selection-point",
        );
    }

    #[test]
    fn arithmetic_assignment_and_method_probes_compare_the_replacement() {
        let arithmetic = CandidateMutant {
            probe: Some("p".into()),
            ..operated("ArithmeticOperator", "-", "a + b", "+")
        };
        expect(
            &arithmetic,
            &with_outcomes("p", &["same", "differs"]),
            INFECTED,
            "replacement-differs",
        );
        let (status, reason) = verdict(&arithmetic, &with_outcomes("p", &["same"]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(
            reason.sentence,
            "`a + b` and `a - b` always gave the same value"
        );
        expect(
            &arithmetic,
            &with_outcomes("p", &["same", "unknown"]),
            UNKNOWN,
            "undecided",
        );
        // A probe placed and no record: the expression never ran.
        expect(&arithmetic, &ran(), NOT_REACHED, "not-evaluated");
        let unprobed = CandidateMutant {
            probe: None,
            ..arithmetic.clone()
        };
        expect(&unprobed, &ran(), UNKNOWN, "no-probe");
        let assignment = CandidateMutant {
            probe: Some("p".into()),
            ..operated("AssignmentOperator", "-=", "x += 1", "+=")
        };
        expect(
            &assignment,
            &with_outcomes("p", &["differs"]),
            INFECTED,
            "replacement-differs",
        );
        let logical = operated("AssignmentOperator", "&&=", "x ||= y", "||=");
        expect(&logical, &ran(), UNKNOWN, "logical-assignment");
        // A method on a receiver that is not a built-in records nothing.
        let method = CandidateMutant {
            probe: Some("p".into()),
            ..mutant("MethodExpression", "every", "xs.some(f)")
        };
        expect(&method, &ran(), UNKNOWN, "no-method-record");
        // A Python value made `None` records nothing where its evaluation
        // raised, which the mutant skips.
        let none = CandidateMutant {
            probe: Some("m.py:1:5-1:9#none".into()),
            ..mutant("AssignmentValue", "None", "x = f()")
        };
        expect(&none, &ran(), UNKNOWN, "value-not-recorded");
        // A Python arithmetic site may go unprobed once decided; a
        // JavaScript one that recorded nothing never ran.
        let python_arith = CandidateMutant {
            probe: Some("m.py:1:5-1:10#arith".into()),
            ..mutant("ArithmeticOperator", "-", "a + b")
        };
        expect(&python_arith, &ran(), UNKNOWN, "value-not-recorded");
        let javascript_arith = CandidateMutant {
            probe: Some("m.js:1:5-1:10#arith".into()),
            ..mutant("ArithmeticOperator", "-", "a + b")
        };
        expect(&javascript_arith, &ran(), NOT_REACHED, "not-evaluated");
        expect(
            &none,
            &with_outcomes("m.py:1:5-1:9#none", &["same"]),
            NOT_INFECTED,
            "replacement-same",
        );
        let (status, reason) = verdict(&method, &with_outcomes("p", &["same"]));
        assert_eq!(status, NOT_INFECTED);
        assert_eq!(
            reason.sentence,
            "`xs.some(f)` and its `every` always gave the same value"
        );
    }

    #[test]
    fn an_arrow_is_decided_by_its_values_or_by_its_body() {
        let probed = CandidateMutant {
            probe: Some("p".into()),
            arrow: Some(ArrowLink {
                effects: false,
                never_undefined: false,
            }),
            ..mutant("ArrowFunction", "undefined", "(x) => x.id")
        };
        expect(
            &probed,
            &with_outcomes("p", &["undefined", "defined"]),
            INFECTED,
            "returned-value",
        );
        expect(
            &probed,
            &with_outcomes("p", &["undefined"]),
            NOT_INFECTED,
            "always-undefined",
        );
        expect(&probed, &ran(), UNKNOWN, "no-value-record");
        let effects = CandidateMutant {
            probe: None,
            arrow: Some(ArrowLink {
                effects: true,
                never_undefined: false,
            }),
            ..probed.clone()
        };
        expect(&effects, &ran(), PROXY, "effects-ran");
        let defined = CandidateMutant {
            probe: None,
            arrow: Some(ArrowLink {
                effects: false,
                never_undefined: true,
            }),
            ..probed.clone()
        };
        expect(&defined, &ran(), INFECTED, "never-undefined");
        let mut only_statement = Observations::default();
        only_statement.hits.insert("s".into());
        expect(&defined, &only_statement, NOT_REACHED, "function-not-run");
        let pointless = CandidateMutant {
            function: None,
            ..defined
        };
        expect(&pointless, &ran(), UNKNOWN, "no-function-point");
    }

    #[test]
    fn a_verdict_from_outcomes_a_server_process_does_not_record_is_unknown_there() {
        let mut server = ran();
        server.server_hits.insert("s".into());
        let boundary = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", "<=", "a < b", "<")
        };
        // No record, and outcomes that say "never equal": both may be the
        // server's silence.
        expect(&boundary, &server, UNKNOWN, "server-process");
        let mut never_equal = with_outcomes("c", &["lt"]);
        never_equal.server_hits.insert("s".into());
        expect(&boundary, &never_equal, UNKNOWN, "server-process");
        // An infection seen is seen.
        let mut equal = with_outcomes("c", &["eq"]);
        equal.server_hits.insert("s".into());
        expect(&boundary, &equal, INFECTED, "operands-equal");
        let arithmetic = CandidateMutant {
            probe: Some("p".into()),
            ..operated("ArithmeticOperator", "-", "a + b", "+")
        };
        expect(&arithmetic, &server, UNKNOWN, "server-process");
        let selection = CandidateMutant {
            branch: selection(BranchRole::Value, "&&"),
            ..mutant("ConditionalExpression", "true", "a > 0 && b > 0")
        };
        expect(&selection, &server, UNKNOWN, "server-process");
        // Decision vectors are recorded there: a verdict from them stands.
        let mut vectors = with_vectors(&[(&[Some(true), Some(true)], true)]);
        vectors.server_hits.insert("s".into());
        let decision = CandidateMutant {
            decision: decided("d", None, None),
            ..mutant("ConditionalExpression", "true", "a && b")
        };
        expect(&decision, &vectors, NOT_INFECTED, "decision-always");
        // A condition that calls something: always true, yet the literal
        // skips the call.
        let calling = CandidateMutant {
            effects: true,
            ..decision.clone()
        };
        expect(&calling, &vectors, UNKNOWN, "condition-effects");
        // A statement never run is not reached wherever the code lives.
        let mut elsewhere = Observations::default();
        elsewhere.server_hits.insert("t".into());
        expect(&boundary, &elsewhere, NOT_REACHED, "statement-not-run");
    }

    /// A server process that records values is read as a test process is:
    /// its hits are no `server_hits`, and its silence decides.
    #[test]
    fn a_verdict_from_a_server_process_that_records_values_stands() {
        use crate::coverage_report::{ComparisonSnapshot, RuntimeSnapshot, ServerRecord};
        let record = |kind: &str, id: &str| ServerRecord {
            probe: crate::coverage_report::ServerProbe {
                record_type: kind.into(),
                vector: None,
                id: Some(id.into()),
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
        let served = |values: bool, outcomes: &[&str]| {
            let mut raw: RawTestResult = serde_json::from_value(serde_json::json!({
                "test": "t", "provenance": {"runner": "r", "kind": "e2e", "source": "s"}
            }))
            .unwrap();
            raw.server = vec![record("hit", "s"), record("hit", "f")];
            if values {
                raw.server.insert(0, record(SERVER_VALUES_RECORD, ""));
                raw.runtime = vec![RuntimeSnapshot {
                    comparisons: vec![ComparisonSnapshot {
                        id: "c".into(),
                        outcomes: outcomes.iter().map(|outcome| (*outcome).into()).collect(),
                    }],
                    ..RuntimeSnapshot::default()
                }];
            }
            observations(&[raw])
        };
        let boundary = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", "<=", "a < b", "<")
        };
        expect(
            &boundary,
            &served(true, &["lt"]),
            NOT_INFECTED,
            "operands-never-equal",
        );
        expect(
            &boundary,
            &served(true, &["eq"]),
            INFECTED,
            "operands-equal",
        );
        // No record of the comparison from a process that records values:
        // it never ran there.
        expect(
            &boundary,
            &served(true, &[]),
            NOT_REACHED,
            "comparison-not-evaluated",
        );
        // An older runtime's process: its silence is unknown.
        expect(&boundary, &served(false, &[]), UNKNOWN, "server-process");
    }

    /// A merged run's tests measured without the probes ran code and
    /// recorded no values: what their silence would decide is unknown.
    #[test]
    fn a_verdict_from_values_tests_measured_without_the_probes_lack_is_unknown() {
        let boundary = CandidateMutant {
            compare: Some("c".into()),
            ..operated("EqualityOperator", "<=", "a < b", "<")
        };
        let mut unvalued = ran();
        unvalued.unvalued_hits.insert("s".into());
        expect(&boundary, &unvalued, UNKNOWN, "values-not-recorded");
        let mut never_equal = with_outcomes("c", &["lt"]);
        never_equal.unvalued_hits.insert("s".into());
        expect(&boundary, &never_equal, UNKNOWN, "values-not-recorded");
        let mut equal = with_outcomes("c", &["eq"]);
        equal.unvalued_hits.insert("s".into());
        expect(&boundary, &equal, INFECTED, "operands-equal");
        // Only where those tests ran it.
        let mut elsewhere = with_outcomes("c", &["lt"]);
        elsewhere.unvalued_hits.insert("t".into());
        expect(&boundary, &elsewhere, NOT_INFECTED, "operands-never-equal");
    }

    /// A mutant whose operator is unknown, or lies past the end of its
    /// code, has no operands: its verdict says so, its replacement is its
    /// descriptor and it is not shown shorter.
    #[test]
    fn a_mutant_without_an_operator_in_its_code_has_no_operands() {
        expect(
            &mutant("EqualityOperator", "<=", "a < b"),
            &ran(),
            UNKNOWN,
            "no-operator",
        );
        expect(
            &mutant("LogicalOperator", "||", "a && b"),
            &ran(),
            UNKNOWN,
            "no-operator",
        );
        let at = |at: usize, text: &str| CandidateMutant {
            operator: Some(MutantOperator {
                text: text.into(),
                at,
            }),
            ..mutant("EqualityOperator", "<=", "a < b")
        };
        // Past the end, and running past it.
        for outside in [at(10, "<"), at(4, "<=")] {
            expect(&outside, &ran(), UNKNOWN, "no-operator");
            assert_eq!(replaced(&outside), "<=");
            assert!(abbreviated(&outside).is_none());
        }
        // An operator that starts the code leaves no left operand to cut.
        let negation = CandidateMutant {
            operator: Some(MutantOperator {
                text: "!".into(),
                at: 0,
            }),
            ..mutant("BooleanLiteral", "removed", "!ok")
        };
        assert!(abbreviated(&negation).is_none());
    }

    /// `<` and `>` are false where their operands are equal, `>` true where
    /// the left one is greater.
    #[test]
    fn a_forced_relational_comparison_reads_its_operands_relation_by_its_operator() {
        let less = CandidateMutant {
            compare: Some("c".into()),
            ..operated("ConditionalExpression", "false", "a < b", "<")
        };
        expect(
            &less,
            &with_outcomes("c", &["eq"]),
            NOT_INFECTED,
            "comparison-always",
        );
        let greater = CandidateMutant {
            compare: Some("c".into()),
            ..operated("ConditionalExpression", "false", "a > b", ">")
        };
        expect(
            &greater,
            &with_outcomes("c", &["gt"]),
            INFECTED,
            "opposite-value",
        );
    }

    /// A negated comparison of the first two of several conditions has no
    /// rule: a comparison is one condition.
    #[test]
    fn a_negated_comparison_linked_to_a_prefix_of_conditions_is_unknown() {
        let prefix = CandidateMutant {
            decision: decided("d", None, Some(2)),
            ..operated("EqualityOperator", "!==", "a === b", "===")
        };
        expect(
            &prefix,
            &with_vectors(&[(&[Some(true), Some(false)], false)]),
            UNKNOWN,
            "no-rule",
        );
    }

    /// A left operand's truthiness where the right one never ran, read from
    /// the value it gave: a `&&`'s left is truthy where that value is, and a
    /// `??`'s present left is the value whatever its truthiness.
    #[test]
    fn a_forced_left_operand_s_truthiness_follows_from_a_value_the_left_gave() {
        let left = |operator: &str| CandidateMutant {
            branch: selection(BranchRole::Left, operator),
            ..mutant("ConditionalExpression", "true", "a > 0")
        };
        expect(
            &left("&&"),
            &with_logicals(&[(false, true)]),
            NOT_INFECTED,
            "operand-always",
        );
        expect(
            &left("??"),
            &with_logicals(&[(false, false)]),
            INFECTED,
            "opposite-value",
        );
    }

    /// An event that is neither a hit nor a decision with its vector says
    /// nothing a verdict reads.
    #[test]
    fn an_event_that_is_no_hit_and_no_decision_vector_is_not_observed() {
        use crate::coverage_report::{RuntimeEvent, RuntimeSnapshot};
        let event = |kind: &str| RuntimeEvent {
            event_type: kind.into(),
            id: "d".into(),
            vector: None,
            timestamp_ms: 0,
            phase_id: None,
            environment: "server".into(),
        };
        let mut raw: RawTestResult = serde_json::from_value(serde_json::json!({
            "test": "t", "provenance": {"runner": "r", "kind": "unit", "source": "s"}
        }))
        .unwrap();
        raw.runtime = vec![RuntimeSnapshot {
            events: vec![event("decision"), event("phase")],
            ..RuntimeSnapshot::default()
        }];
        let observed = observations(&[raw]);
        assert!(observed.hits.is_empty());
        assert!(observed.decisions.is_empty());
    }

    /// The listed mutants with their verdicts: a hint of a rule this build
    /// does not know is left out, tests listed without values that are not
    /// among the results change nothing, a list of no files gives no
    /// mutants, and one of no mutant set no results.
    #[test]
    fn results_list_each_mutant_with_only_the_hints_this_build_knows() {
        let listed = |files: Vec<(&str, Vec<CandidateMutant>)>| MutantsFile {
            schema_version: 1,
            mutant_set: Some("stryker-js@10.1.1".into()),
            mutant_sets: Default::default(),
            languages: Default::default(),
            files: files
                .into_iter()
                .map(|(file, mutants)| (file.to_owned(), mutants))
                .collect(),
            tests_without_values: vec!["elsewhere".into()],
        };
        let hinted = CandidateMutant {
            untestable: Some(crate::js_mutant_links::StaticNote {
                rule: "a-later-hint".into(),
                reason: "r".into(),
            }),
            ..mutant("StringLiteral", "empty", "\"x\"")
        };
        let results = results(&[], Some(listed(vec![("a.ts", vec![hinted])]))).unwrap();
        let [only] = results.mutants.as_slice() else {
            panic!("{:?}", results.mutants);
        };
        assert_eq!(
            (only.file.as_str(), &only.status, &only.untestable),
            ("a.ts", &MutantStatus::NotReached, &None)
        );
        let none = super::results(&[], Some(listed(vec![]))).unwrap();
        assert!(none.mutants.is_empty());
        // A list that names no mutant set lists none.
        let unnamed = MutantsFile {
            mutant_set: None,
            mutant_sets: Default::default(),
            languages: Default::default(),
            ..listed(vec![])
        };
        assert!(super::results(&[], Some(unnamed)).is_none());
    }

    /// `_` and `$` are word characters: a cut beside one would split a
    /// name. A cut that splits a word in only the replacement still moves.
    #[test]
    fn a_change_is_not_cut_inside_a_name_or_a_word_of_either_text() {
        assert_eq!(differing("x_a", "y_a"), None);
        assert_eq!(differing("x$a", "y$a"), None);
        assert_eq!(differing("x.a", "y.a"), Some(("x", "y", false, true)));
        assert_eq!(differing("a+b", "a+cb"), Some(("b", "cb", true, false)));
    }

    // Coverage of PIT's mutators' weak verdicts (`pit_mutator`).

    /// A PIT boundary mutant is decided by its comparison's operands: equal
    /// once infects it; never equal leaves it uninfected, said of the
    /// operands where it knows them; an outcome the probe does not name
    /// decides nothing. A probe that recorded nothing says the code never
    /// ran.
    #[test]
    fn a_pit_boundary_mutant_is_decided_by_its_operands() {
        let boundary = CandidateMutant {
            compare: Some("site".into()),
            ..mutant("ConditionalsBoundary", "<=", "a < b")
        };
        expect(
            &boundary,
            &with_outcomes("site", &["lt", "eq"]),
            INFECTED,
            "operands-equal",
        );
        let (status, reason) = verdict(&boundary, &with_outcomes("site", &["lt", "gt"]));
        assert_eq!(
            (status, reason.code, reason.sentence.as_str()),
            (
                Status::NotInfected,
                "operands-never-equal",
                "the operands were never equal"
            )
        );
        expect(
            &boundary,
            &with_outcomes("site", &["lt", "same"]),
            Status::Unknown,
            "unrecorded-outcome",
        );
        expect(&boundary, &ran(), Status::NotReached, "not-evaluated");
    }

    /// A PIT return mutant whose probe saw only the value it returns
    /// instead is not infected, for each kind of value; a value no outcome
    /// names (an empty stream) is another value.
    #[test]
    fn a_pit_return_mutant_returning_what_was_returned_is_not_infected() {
        for (mutator, replacement, outcome) in [
            ("BooleanFalseReturnVals", "false", "boolean-false"),
            ("NullReturnVals", "null", "null"),
            ("EmptyObjectReturnVals", "\"\"", "empty-string"),
            ("EmptyObjectReturnVals", "emptyList", "empty-list"),
            ("EmptyObjectReturnVals", "emptySet", "empty-set"),
            ("EmptyObjectReturnVals", "emptyMap", "empty-map"),
            ("EmptyObjectReturnVals", "Optional.empty", "empty-optional"),
            ("EmptyObjectReturnVals", "0", "boxed-zero"),
        ] {
            let returned = CandidateMutant {
                probe: Some("site".into()),
                ..mutant(mutator, replacement, "x")
            };
            expect(
                &returned,
                &with_outcomes("site", &[outcome]),
                Status::NotInfected,
                "returned-replacement",
            );
            expect(
                &returned,
                &with_outcomes("site", &[outcome, "other"]),
                INFECTED,
                "returned-other",
            );
        }
        let stream = CandidateMutant {
            probe: Some("site".into()),
            ..mutant("EmptyObjectReturnVals", "Stream.empty", "s")
        };
        expect(
            &stream,
            &with_outcomes("site", &["other"]),
            INFECTED,
            "returned-other",
        );
    }

    /// A PIT operation mutant's probe that names neither `same` nor
    /// `differs` decides nothing; without a probe, a call PIT removes is
    /// infected where it ran (a proxy) and not reached where it did not.
    #[test]
    fn pit_operation_and_call_mutants_without_a_deciding_record() {
        let math = CandidateMutant {
            probe: Some("site".into()),
            ..mutant("Math", "-", "a + b")
        };
        expect(
            &math,
            &with_outcomes("site", &["same", "eq"]),
            Status::Unknown,
            "unrecorded-outcome",
        );
        let call = mutant("VoidMethodCall", "log", "log()");
        expect(&call, &ran(), PROXY, "statement-ran");
        expect(
            &call,
            &Observations::default(),
            Status::NotReached,
            "statement-not-run",
        );
    }

    /// A mutant in a Kotlin expression body takes the body's reach probe:
    /// where the body never ran it was not reached; where it ran, it is
    /// decided as a mutant with no probe is.
    #[test]
    fn a_pit_mutant_in_an_expression_body_is_reached_where_its_body_ran() {
        let call = CandidateMutant {
            probe: Some("A.kt:1:11-1:16#reach".into()),
            ..mutant("VoidMethodCall", "log", "log()")
        };
        expect(&call, &ran(), Status::NotReached, "not-evaluated");
        expect(
            &call,
            &with_outcomes("A.kt:1:11-1:16#reach", &["ran"]),
            PROXY,
            "statement-ran",
        );
        let math = CandidateMutant {
            probe: Some("A.kt:1:11-1:16#reach".into()),
            ..mutant("Math", "-", "a + b")
        };
        expect(
            &math,
            &with_outcomes("A.kt:1:11-1:16#reach", &["ran"]),
            Status::Unknown,
            "no-probe",
        );
    }
}
