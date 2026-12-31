//! Supercov-owned Ruby obligation discovery.
//!
//! Prism (Ruby's own parser) supplies syntax and exact byte ranges. Supercov
//! owns the denominator: every statement, method, decision and branch
//! obligation is decided here, ahead of the run, from source alone.
//!
//! Alongside the shared [`CoverageManifest`] this module emits a *probe plan*
//! for the stdlib-only Ruby runtime. Every statement takes a probe that notes
//! it ran, one store and no call. The statement that starts a branch body or
//! a method body proves the branch, the method and the decision outcome it
//! witnesses (the `implied` map), and what has no such statement -- an
//! else-less or modifier `if`, a ternary, `&.`, a `case` without `else`, an
//! empty body -- gets a probe of its own, as do the operands of `&&`/`||`
//! for MC/DC, `||=`, loop entry and `rescue` flow.
//!
//! Ruby's own `Coverage` is asked for lines alone, for what loads without
//! probes: asking it for `branches` and `methods` made every sample rebuild
//! both tables for every loaded file.
//!
//! No insertion contains a newline, so line numbers, backtraces and the
//! stdlib line table stay exact.

use std::collections::{BTreeMap, BTreeSet};

use ruby_prism::{
    AndNode, BeginNode, CallNode, CaseMatchNode, CaseNode, DefNode, ForNode, IfNode, Location,
    Node, OrNode, RescueModifierNode, RescueNode, StatementsNode, UnlessNode, UntilNode, Visit,
    WhileNode,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    coverage_analysis::PointKind,
    coverage_report::{
        BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
    },
    ruby_probes::{RUBY_LOOP_TABLE, condition_ends, numbers, split_stored, stored},
};

pub const RUBY_PROBE_PLAN_VERSION: u32 = 3;
/// Global the runtime binds its probe receiver to. Chosen to be unpronounceable
/// in application code.
pub const RUBY_PROBE_RECEIVER: &str = "$__supercov";

/// The receiver of a project that uses Ractors. A non-main Ractor cannot
/// touch a global, so a probe of code it calls raised `Ractor::IsolationError`
/// in the user's code; a module constant it can call, and this one records
/// only in the main Ractor (`Supercov::RactorSafe` in the runtime).
pub const RUBY_RACTOR_SAFE_RECEIVER: &str = "::Supercov::RactorSafe";

/// Block-taking methods whose block runs once per element (or per count):
/// the idiomatic Ruby loops. Methods that may call the block zero times on a
/// non-empty receiver (`cycle`, `loop`, `lazy`) are deliberately absent.
const ITERATORS: &[&[u8]] = &[
    b"each",
    b"each_with_index",
    b"each_with_object",
    b"each_pair",
    b"each_key",
    b"each_value",
    b"each_char",
    b"each_byte",
    b"each_line",
    b"each_slice",
    b"each_cons",
    b"each_entry",
    b"each_index",
    b"reverse_each",
    b"map",
    b"collect",
    b"flat_map",
    b"collect_concat",
    b"filter_map",
    b"select",
    b"filter",
    b"reject",
    b"find",
    b"detect",
    b"find_index",
    b"find_all",
    b"all?",
    b"any?",
    b"none?",
    b"one?",
    b"count",
    b"sum",
    b"min_by",
    b"max_by",
    b"sort_by",
    b"group_by",
    b"partition",
    b"inject",
    b"reduce",
    b"take_while",
    b"drop_while",
    b"times",
    b"upto",
    b"downto",
    b"step",
];
pub const BEGIN_BODY_LIMITATION: &str = "ruby-begin-completion-unmeasured";
/// A `Ractor.new` block cannot call the probes: a non-main Ractor cannot read
/// the receiver global, so a probe there raises where the untouched program
/// ran. Nothing is inserted inside one; what only a probe could prove there
/// is unmeasured and declared at the block.
pub const RACTOR_BLOCK_LIMITATION: &str = "ruby-ractor-block-unprobed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RubyInstrumenterError {
    Parse(String),
}

impl std::fmt::Display for RubyInstrumenterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(error) => write!(formatter, "Ruby parse failed: {error}"),
        }
    }
}

impl std::error::Error for RubyInstrumenterError {}

/// One text insertion the runtime applies to the original source before
/// compiling it. Offsets are bytes into the original file; the runtime applies
/// insertions from the end of the file backwards, so offsets stay valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Edit {
    pub offset: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImpliedDecision {
    pub id: String,
    pub value: bool,
    pub outcome: String,
}

/// What observing one obligation also proves: the branch body it starts, the
/// method it opens, the single-condition decision outcome it witnesses. Keyed
/// by the statement (or decision outcome) whose hit implies the rest, so the
/// runtime pays one hash lookup per first sighting and nothing per execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImpliedPlan {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ImpliedDecision>,
}

/// Short-circuit structure of a decision. Leaves are condition indexes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConditionTree {
    Leaf(usize),
    Node {
        op: String,
        items: Vec<ConditionTree>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        negate: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DerivedLogical {
    pub previous_leaves: Vec<usize>,
    pub operand_leaves: Vec<usize>,
    pub short_circuit: String,
    pub evaluated: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoopTarget {
    pub id: String,
    pub zero: String,
    pub entered: String,
    /// `until` enters the body when the predicate is falsy.
    pub until: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandlerTarget {
    pub id: String,
    pub missed: String,
    pub selected: String,
}

/// What a probe call reports. The runtime looks the key up and records the
/// obligations named here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProbeTarget {
    /// `s(k)`: a statement sharing a line with an earlier statement ran.
    #[serde(rename_all = "camelCase")]
    Statement { id: String },
    /// `c(k, i, v)` per condition, `d(k, v)` or `w(k, v)` for the outcome.
    #[serde(rename_all = "camelCase")]
    Decision {
        id: String,
        width: usize,
        not: Vec<bool>,
        tree: ConditionTree,
        outcome_true: String,
        outcome_false: String,
        logical: Vec<DerivedLogical>,
        #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
        loop_: Option<LoopTarget>,
    },
    /// `f(k, collection)` at the loop head and `fb(k)` as the first body statement.
    #[serde(rename_all = "camelCase")]
    For {
        id: String,
        zero: String,
        entered: String,
    },
    /// `l(k, left)` for value-context `&&`/`||`/`||=`/`&&=`.
    #[serde(rename_all = "camelCase")]
    Logical {
        op: String,
        short_circuit: String,
        evaluated: String,
    },
    /// `pre(k)` before an operator assignment whose target cannot be re-read
    /// without side effects, `es(k)` as the first thing its right side does:
    /// arrivals that never started the right side are short-circuits.
    #[serde(rename_all = "camelCase")]
    Arrival {
        short_circuit: String,
        evaluated: String,
    },
    /// `n(k, receiver)` before `&.`: the receiver was nil, or the method was
    /// called.
    #[serde(rename_all = "camelCase")]
    SafeNavigation { nil: String, called: String },
    /// `hs(k)` where a branch body or method body would start when it has no
    /// statement to observe: the alternatives (and method) it proves.
    #[serde(rename_all = "camelCase")]
    Hits { ids: Vec<String> },
    /// `ok(k, v)`/`ok0(k)` completion, `h(k, n)` handler entry, `p(k)`
    /// propagation, `hm(k, v)` rescue-modifier fallback.
    #[serde(rename_all = "camelCase")]
    Try {
        id: String,
        success: String,
        raised: String,
        handlers: Vec<HandlerTarget>,
    },
    /// `bo(k, left)` around a binary operator's receiver, measuring the
    /// mutant gem's mutants of that operator: each `kind` (another operator,
    /// `left`, `right`, `not:eql?`, `true`, `false`, `nil`) is recorded at
    /// `<site>#<kind>` as the mutant's value `same` as the original's,
    /// `differs`, or `unknown`. In a `condition`, values are compared by
    /// their truth alone.
    #[serde(rename_all = "camelCase")]
    Operand {
        site: String,
        kinds: Vec<String>,
        condition: bool,
    },
    /// `mc(k, receiver)` around a method call's receiver: the call is made
    /// on the probe's stand-in, which computes the original and each
    /// mutant's value -- another method, the receiver alone, `true`,
    /// `false`, `nil` -- where the receiver and arguments are plain values.
    #[serde(rename_all = "camelCase")]
    Call {
        site: String,
        kinds: Vec<String>,
        condition: bool,
    },
    /// `cv(k, predicate)` around an `if`/`unless` predicate that reads a
    /// variable: whether its truth is that of `true` or `false`.
    #[serde(rename_all = "camelCase")]
    Truth { site: String, kinds: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RubyFilePlan {
    pub edits: Vec<Edit>,
    /// The first number of the file's probes, and the one after its last.
    pub probe_keys: [u64; 2],
    /// Line -> statement id for statements that own their first line, which
    /// Ruby's line table reports for a file loaded without its probes.
    pub lines: BTreeMap<usize, String>,
    /// Those of `lines` in a `Ractor.new` block, which take no probe: Ruby's
    /// own line table alone reports them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unprobed: BTreeMap<usize, String>,
    /// Obligation id -> what its observation implies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub implied: BTreeMap<String, ImpliedPlan>,
    /// What only a probe proves, unless a statement of `lines` implies it:
    /// each statement without a line of its own, each function and each
    /// alternative. A file that loads without its probes declares these.
    pub probed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RubyProbePlan {
    pub version: u32,
    pub root: String,
    pub receiver: String,
    pub files: BTreeMap<String, RubyFilePlan>,
    pub probes: BTreeMap<u64, ProbeTarget>,
    /// The project's code or tests mention Ractors: every probe goes through
    /// [`RUBY_RACTOR_SAFE_RECEIVER`], statements included, which a project
    /// without them never pays for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ractors: bool,
}

impl ProbeTarget {
    /// Whether the probe compares what a mutant would give, which the runtime
    /// needs the target for.
    pub fn compares_values(&self) -> bool {
        matches!(
            self,
            Self::Operand { .. } | Self::Call { .. } | Self::Truth { .. }
        )
    }
}

impl RubyProbePlan {
    /// Send every probe through the Ractor-safe receiver.
    pub fn use_ractor_safe_receiver(&mut self) {
        let global = format!("{RUBY_PROBE_RECEIVER}.");
        let safe = format!("{RUBY_RACTOR_SAFE_RECEIVER}.");
        self.files
            .values_mut()
            .flat_map(|file| &mut file.edits)
            .for_each(|edit| {
                edit.text = stores_as_calls(&edit.text).replace(&global, &safe);
            });
        self.receiver = RUBY_RACTOR_SAFE_RECEIVER.into();
        self.ractors = true;
    }
}

/// Manifest obligations (points, decisions, branches) that only a probe can
/// prove.
fn probe_obligations_of(probes: &BTreeMap<u64, ProbeTarget>) -> Vec<String> {
    {
        let mut ids = BTreeSet::new();
        probes.values().for_each(|target| {
            match target {
                ProbeTarget::Statement { id } => {
                    ids.insert(id.clone());
                }
                ProbeTarget::Decision {
                    id,
                    outcome_true,
                    logical,
                    loop_,
                    ..
                } => {
                    ids.insert(id.clone());
                    ids.insert(branch_of(outcome_true));
                    ids.extend(
                        logical
                            .iter()
                            .map(|derived| branch_of(&derived.short_circuit)),
                    );
                    if let Some(loop_) = loop_ {
                        ids.insert(loop_.id.clone());
                    }
                }
                ProbeTarget::For { id, .. } => {
                    ids.insert(id.clone());
                }
                ProbeTarget::Logical { short_circuit, .. }
                | ProbeTarget::Arrival { short_circuit, .. } => {
                    ids.insert(branch_of(short_circuit));
                }
                ProbeTarget::SafeNavigation { nil, .. } => {
                    ids.insert(branch_of(nil));
                }
                // A hit proves at least one alternative.
                ProbeTarget::Hits { ids: proven } => {
                    ids.extend(proven.iter().map(|id| obligation_of(id)));
                }
                ProbeTarget::Try { id, handlers, .. } => {
                    ids.insert(id.clone());
                    ids.extend(handlers.iter().map(|handler| handler.id.clone()));
                }
                // Values, not obligations.
                ProbeTarget::Operand { .. }
                | ProbeTarget::Call { .. }
                | ProbeTarget::Truth { .. } => {}
            }
        });
        ids.into_iter().collect()
    }
}

/// The probe numbers an insertion's text names: every
/// `<receiver>.<name>(<number>` and `<table>[<number>]`.
fn probe_numbers_in(text: &str) -> Vec<u64> {
    let mut keys = Vec::new();
    let text = stores_as_calls(text);
    let mut rest = text.as_str();
    while let Some(position) = rest.find(RUBY_PROBE_RECEIVER) {
        rest = &rest[position + RUBY_PROBE_RECEIVER.len()..];
        let Some(open) = rest.find(['(', '[']) else {
            break;
        };
        rest = &rest[open + 1..];
        let end = rest.find([')', ']', ',']).unwrap_or(rest.len());
        // Every probe opens with a number (`.hs(12`, `.c(12, 0`), so this
        // always reads.
        keys.extend(rest[..end].parse::<u64>().ok());
    }
    keys
}

/// Record whether the loop of `key` is inside its body.
fn looping(key: u64, inside: bool) -> String {
    format!("{RUBY_LOOP_TABLE}[{key}] = {inside}")
}

/// `text` with each store into a probe table made a method call instead, for
/// where the store would not reach the table: a non-main Ractor may not touch
/// a global, and inside a `refine` block an operator the block refines --
/// `Hash#[]=` among them -- is not the one the store means.
fn stores_as_calls(text: &str) -> String {
    let mut called = String::new();
    let mut rest = text;
    while let Some((before, number, after)) = split_stored(rest) {
        called.push_str(before);
        called.push_str(&format!("{RUBY_PROBE_RECEIVER}.t({number}, true)"));
        rest = after;
    }
    called.push_str(rest);
    // `[<number>] = <true or false>`, as `looping` writes it.
    let mut parts = called.split(RUBY_LOOP_TABLE);
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (key, after) = part[1..]
            .split_once("] = ")
            .expect("a table is only stored into");
        let inside = after.starts_with("true");
        let after = &after[inside.to_string().len()..];
        text.push_str(&format!("{RUBY_PROBE_RECEIVER}.lp({key}, {inside}){after}"));
    }
    text
}

/// What Prism gives a `case`'s conditions, and a `case ... in`'s.
const WHEN: &str = "a case's conditions are whens";
const IN: &str = "a case-in's conditions are ins";

/// Every id a probe target names, so implications keyed by any of them can
/// be found when the probe is dropped.
fn target_ids(target: &ProbeTarget) -> Vec<String> {
    match target {
        ProbeTarget::Statement { id } => vec![id.clone()],
        ProbeTarget::Decision {
            id,
            outcome_true,
            outcome_false,
            logical,
            loop_,
            ..
        } => {
            let mut ids = vec![id.clone(), outcome_true.clone(), outcome_false.clone()];
            for derived in logical {
                ids.push(derived.short_circuit.clone());
                ids.push(derived.evaluated.clone());
            }
            if let Some(loop_) = loop_ {
                ids.push(loop_.zero.clone());
                ids.push(loop_.entered.clone());
            }
            ids
        }
        ProbeTarget::For { id, zero, entered } => vec![id.clone(), zero.clone(), entered.clone()],
        ProbeTarget::Logical {
            short_circuit,
            evaluated,
            ..
        }
        | ProbeTarget::Arrival {
            short_circuit,
            evaluated,
        } => vec![short_circuit.clone(), evaluated.clone()],
        ProbeTarget::Try {
            id,
            success,
            raised,
            handlers,
        } => {
            let mut ids = vec![id.clone(), success.clone(), raised.clone()];
            // A try has a handler at least.
            ids.extend(handlers.iter().flat_map(|handler| {
                [
                    handler.id.clone(),
                    handler.missed.clone(),
                    handler.selected.clone(),
                ]
            }));
            ids
        }
        ProbeTarget::SafeNavigation { nil, called } => vec![nil.clone(), called.clone()],
        ProbeTarget::Hits { ids } => ids.clone(),
        ProbeTarget::Operand { .. } | ProbeTarget::Call { .. } | ProbeTarget::Truth { .. } => {
            Vec::new()
        }
    }
}

/// `rb:branch:<hash>:alternative` -> `rb:branch:<hash>`; decision outcome
/// branches are `rb:decision:<hash>:outcome`.
fn branch_of(alternative: &str) -> String {
    alternative
        .rsplit_once(':')
        .map_or(alternative, |(branch, _)| branch)
        .to_owned()
}

/// The manifest obligation an id names: a point (`rb:statement:<hash>`,
/// `rb:function:<hash>`) is its own obligation; an alternative
/// (`rb:branch:<hash>:selected`, `rb:decision:<hash>:outcome:true`) belongs
/// to its branch.
fn obligation_of(id: &str) -> String {
    if id.matches(':').count() >= 3 {
        branch_of(id)
    } else {
        id.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubyFileObligations {
    pub manifest: CoverageManifest,
    /// The infection probe sites placed (`file:L:C-EL:EC`), where values
    /// were asked for, with the kinds each records on every evaluation.
    pub value_sites: BTreeMap<String, BTreeSet<String>>,
    /// Each statement and function point's byte span, by id: where a
    /// mutant's reach is read from.
    pub point_spans: BTreeMap<String, (PointKind, usize, usize)>,
    pub plan: RubyFilePlan,
    pub probes: BTreeMap<u64, ProbeTarget>,
}

fn stable_id(file: &str, kind: &str, start: usize, end: usize, suffix: &str) -> String {
    let encoded =
        crate::stable_ids::digest(&[file, kind, &start.to_string(), &end.to_string(), suffix]);
    format!("rb:{kind}:{encoded}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EditRank {
    Clause,
    StatementProbe,
    Opener,
    Closer,
}

#[derive(Debug, Clone)]
struct PendingEdit {
    offset: usize,
    rank: EditRank,
    /// Openers sort by ascending depth (outer first), closers by descending.
    order: i64,
    sequence: usize,
    text: String,
}

/// What reads a decision: an `if` its truth alone, an `x = a && b` its value,
/// which its probes then hand back as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Truth,
    Kept,
}

/// The body statements whose execution witnesses each outcome of a
/// single-condition decision. Both sides present: the decision is derived
/// from lines; either side missing: the predicate is probed.
#[derive(Debug, Default)]
struct DecisionProof {
    true_statements: Vec<String>,
    false_statements: Vec<String>,
}

struct Collector<'a> {
    file: &'a str,
    source: &'a [u8],
    line_starts: Vec<usize>,
    manifest: CoverageManifest,
    lines: BTreeMap<usize, String>,
    unprobed: BTreeMap<usize, String>,
    implied: BTreeMap<String, ImpliedPlan>,
    probes: BTreeMap<u64, ProbeTarget>,
    edits: Vec<PendingEdit>,
    first_probe: u64,
    next_probe: &'a mut u64,
    point_ids: BTreeSet<String>,
    decision_ids: BTreeSet<String>,
    branch_ids: BTreeSet<String>,
    claimed_lines: BTreeSet<usize>,
    /// The body of a modifier (`x if c`, `x while c`), by its start offset:
    /// it runs exactly when this decision outcome or loop entry is observed,
    /// and its line belongs to the modifier statement.
    modifier_bodies: BTreeMap<usize, String>,
    /// Start offsets of the body expressions of endless method definitions,
    /// which take a wrapped probe because `def m = s(k); expr` would end the
    /// definition at the probe.
    endless_bodies: std::collections::BTreeSet<usize>,
    /// Offsets of `&&`/`||` nodes that belong to a decision's tree.
    tree_logicals: BTreeSet<usize>,
    /// Statement lists that are expressions in disguise (parentheses, string
    /// interpolation): their children are not statements in the denominator.
    expression_lists: BTreeSet<usize>,
    /// `if`/`unless` nodes that are `case/in` guards, owned by the clause.
    guard_nodes: BTreeSet<usize>,
    /// `elsif` nodes already handled through their parent's chain walk.
    elsif_nodes: BTreeSet<usize>,
    depth: i64,
    /// Whether to place infection probes (`SUPERCOV_MUTANTS=1`).
    values: bool,
    /// Whether branches are measured: unless the run left them out
    /// (`--metric lines`), when a probe that records only a branch, loop or
    /// decision outcome is not placed -- unless a statement is proven by it
    /// (`proving`).
    branches_measured: bool,
    /// The outcomes and loop entries a statement is proven by (`x if a && b`,
    /// `x while c`): their probes stay whatever the run measures.
    proving: BTreeSet<String>,
    value_sites: BTreeMap<String, BTreeSet<String>>,
    /// Spans of `if`/`unless`/loop predicates: a value there is read only
    /// for its truth.
    predicates: BTreeSet<(usize, usize)>,
    /// Whether the file activates a refinement (`using`), which a call made
    /// from the runtime would not see.
    refined: bool,
    point_spans: BTreeMap<String, (PointKind, usize, usize)>,
    begin_unmeasured: Vec<(String, usize)>,
    /// Byte ranges of `Ractor.new` blocks; no insertion may land inside.
    ractor_blocks: Vec<(usize, usize)>,
    /// Byte ranges of `refine` blocks. A refinement is active inside its own
    /// block, so an operator the block refines -- `Hash#[]=` among them --
    /// is not the one a table store means; probes there are method calls.
    refine_blocks: Vec<[usize; 2]>,
}

impl<'a> Collector<'a> {
    fn new(file: &'a str, source: &'a [u8], next_probe: &'a mut u64) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(
            source
                .iter()
                .enumerate()
                .filter_map(|(index, byte)| (*byte == b'\n').then_some(index + 1)),
        );
        Self {
            file,
            source,
            line_starts,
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
            lines: BTreeMap::new(),
            unprobed: BTreeMap::new(),
            implied: BTreeMap::new(),
            probes: BTreeMap::new(),
            edits: Vec::new(),
            first_probe: *next_probe,
            next_probe,
            point_ids: BTreeSet::new(),
            point_spans: BTreeMap::new(),
            values: false,
            branches_measured: true,
            proving: BTreeSet::new(),
            value_sites: BTreeMap::new(),
            predicates: BTreeSet::new(),
            refined: source
                .split(|byte| *byte == b'\n')
                .any(|line| line.trim_ascii_start().starts_with(b"using ")),
            decision_ids: BTreeSet::new(),
            branch_ids: BTreeSet::new(),
            claimed_lines: BTreeSet::new(),
            modifier_bodies: BTreeMap::new(),
            endless_bodies: std::collections::BTreeSet::new(),
            tree_logicals: BTreeSet::new(),
            expression_lists: BTreeSet::new(),
            guard_nodes: BTreeSet::new(),
            elsif_nodes: BTreeSet::new(),
            depth: 0,
            begin_unmeasured: Vec::new(),
            ractor_blocks: Vec::new(),
            refine_blocks: Vec::new(),
        }
    }

    // -- positions ----------------------------------------------------------

    fn line_column(&self, offset: usize) -> (usize, usize) {
        let line_index = self.line_starts.partition_point(|start| *start <= offset) - 1;
        (line_index + 1, offset - self.line_starts[line_index])
    }

    fn text(&self, start: usize, end: usize) -> String {
        String::from_utf8_lossy(&self.source[start.min(end)..end.min(self.source.len())])
            .trim()
            .to_owned()
    }

    // -- edits --------------------------------------------------------------

    /// No edit holds a newline, so every line keeps its number; the tests
    /// check this of every shape they probe.
    fn edit(&mut self, offset: usize, rank: EditRank, text: String) {
        let order = match rank {
            EditRank::Opener => self.depth,
            EditRank::Closer => -self.depth,
            _ => 0,
        };
        let sequence = self.edits.len();
        self.edits.push(PendingEdit {
            offset,
            rank,
            order,
            sequence,
            text,
        });
    }

    fn probe_key(&mut self, target: ProbeTarget) -> u64 {
        let key = *self.next_probe;
        *self.next_probe += numbers(&target);
        self.probes.insert(key, target);
        key
    }

    /// The site of a value probe over `start..end`, as the mutant gem's
    /// located node spans it, unless the span is inside a `Ractor.new` block.
    /// Nodes nest, so a node that starts inside a block ends inside it.
    fn value_site(&self, start: usize, end: usize) -> Option<String> {
        if self
            .ractor_blocks
            .iter()
            .any(|&(from, to)| (from..to).contains(&start))
        {
            return None;
        }
        let (start_line, start_column) = crate::ruby_mutants::position(self.source, start);
        let (end_line, end_column) = crate::ruby_mutants::position(self.source, end);
        Some(format!(
            "{}:{start_line}:{start_column}-{end_line}:{end_column}",
            self.file
        ))
    }

    fn is_predicate(&self, location: &Location<'_>) -> bool {
        self.predicates
            .contains(&(location.start_offset(), location.end_offset()))
    }

    /// Marks a predicate, and probes its truth when it reads a variable:
    /// the call probes cover predicates that call something.
    fn predicate_probe(&mut self, predicate: &Node<'_>, truth: bool) {
        let location = predicate.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        self.predicates.insert((start, end));
        if !self.values || !truth || !variable_read(predicate) {
            return;
        }
        let Some(site) = self.value_site(start, end) else {
            return;
        };
        let kinds = vec!["true".to_owned(), "false".to_owned()];
        let key = self.probe_key(ProbeTarget::Truth {
            site: site.clone(),
            kinds: kinds.clone(),
        });
        // Innermost of the wrappers that span the predicate.
        self.depth += 3;
        self.wrap(start, end, format!("{RUBY_PROBE_RECEIVER}.cv({key}, ("));
        self.depth -= 3;
        self.value_sites.entry(site).or_default().extend(kinds);
    }

    /// An infection probe on a binary operator's receiver: the operator is
    /// then called on the probe's stand-in, which computes the original and
    /// each mutant's value from the same operands. A mutant that leaves an
    /// operand out is measured only where that operand reads a value and so
    /// does nothing else.
    fn operand_probe(&mut self, node: &CallNode<'_>) {
        let operator = String::from_utf8_lossy(node.name().as_slice()).into_owned();
        // `=~`, `!~` and `===` are left out: a regexp's match sets `$~`
        // in the frame that calls it, which would be the probe's.
        let binary = matches!(
            operator.as_str(),
            "!=" | "%"
                | "&"
                | "*"
                | "**"
                | "+"
                | "-"
                | "/"
                | "<"
                | "<<"
                | "<="
                | "<=>"
                | "=="
                | ">"
                | ">="
                | ">>"
                | "^"
                | "|"
        );
        // Written as an operator, `a < b` has its receiver and one argument.
        let operands = node.receiver().zip(
            node.arguments()
                .and_then(|arguments| only(arguments.arguments().iter())),
        );
        let Some((receiver, argument)) = operands.filter(|(receiver, _)| {
            binary
                && node.call_operator_loc().is_none()
                && receiver.as_regular_expression_node().is_none()
                && receiver.as_self_node().is_none()
        }) else {
            return;
        };
        let location = node.location();
        let Some(site) = self.value_site(location.start_offset(), location.end_offset()) else {
            return;
        };
        let (left_pure, right_pure) = (pure_value(&receiver), pure_value(&argument));
        let mut kinds = crate::ruby_mutants::operator_kinds(&operator);
        if right_pure {
            kinds.push("left".to_owned());
        }
        if left_pure {
            kinds.push("right".to_owned());
        }
        if left_pure && right_pure {
            kinds.extend(SINGLETON_KINDS.map(str::to_owned));
        }
        let key = self.probe_key(ProbeTarget::Operand {
            site: site.clone(),
            kinds: kinds.clone(),
            condition: self.is_predicate(&location),
        });
        let receiver_location = receiver.location();
        // The receiver is inside the call, and so inside any wrapper of the
        // call that opens where it does: it nests one deeper.
        self.depth += 1;
        self.wrap(
            receiver_location.start_offset(),
            receiver_location.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.bo({key}, ("),
        );
        self.depth -= 1;
        self.value_sites.entry(site).or_default().extend(kinds);
    }

    /// An infection probe on a method call's receiver, where the mutant gem
    /// replaces the call: another method from its table, the receiver
    /// alone, or `true`/`false` for a predicate, and `nil`. The call goes
    /// through the probe's stand-in, which makes it on the receiver and
    /// computes the replacements where the receiver is a plain value.
    fn call_probe(&mut self, node: &CallNode<'_>) {
        let name = String::from_utf8_lossy(node.name().as_slice()).into_owned();
        let Some(receiver) = node.receiver() else {
            return;
        };
        let replacements: Vec<String> = crate::ruby_mutants::selector_replacements(&name)
            .iter()
            .filter(|each| !mutating_method(each))
            .map(|each| (*each).to_owned())
            .collect();
        let predicate = name.ends_with('?');
        let arguments: Vec<Node<'_>> = node
            .arguments()
            .map(|arguments| arguments.arguments().iter().collect())
            .unwrap_or_default();
        if self.refined
            || (replacements.is_empty() && !predicate)
            || mutating_method(&name)
            || BASIC_OBJECT_METHODS.contains(&name.as_str())
            // Operators, `[]` and unary calls: a name from the table or a
            // predicate that is a word is called with a `.`.
            || !name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            || node.is_safe_navigation()
            || node.block().is_some()
            || receiver.as_self_node().is_some()
            || arguments.len() > 2
            || arguments.iter().any(|argument| {
                argument.as_splat_node().is_some()
                    || argument.as_keyword_hash_node().is_some()
                    || argument.as_forwarding_arguments_node().is_some()
            })
        {
            return;
        }
        let location = node.location();
        let Some(site) = self.value_site(location.start_offset(), location.end_offset()) else {
            return;
        };
        let arguments_pure = arguments.iter().all(pure_value);
        let mut kinds = replacements;
        if arguments_pure {
            kinds.push("receiver".to_owned());
            if pure_value(&receiver) {
                if predicate {
                    kinds.extend(["true".to_owned(), "false".to_owned()]);
                }
                kinds.push("nil".to_owned());
            }
        }
        let key = self.probe_key(ProbeTarget::Call {
            site: site.clone(),
            kinds: kinds.clone(),
            condition: self.is_predicate(&location),
        });
        let receiver_location = receiver.location();
        self.depth += 1;
        self.wrap(
            receiver_location.start_offset(),
            receiver_location.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.mc({key}, ("),
        );
        self.depth -= 1;
        self.value_sites.entry(site).or_default().extend(kinds);
    }

    fn wrap(&mut self, start: usize, end: usize, opener: String) {
        self.wrap_in(start, end, opener, "))".into());
    }

    fn wrap_in(&mut self, start: usize, end: usize, opener: String, closer: String) {
        self.edit(start, EditRank::Opener, opener);
        self.edit(end, EditRank::Closer, closer);
    }

    /// A condition read for its truth alone, which it keeps: `whens` are the
    /// stores its being false, and its being true, runs, one of them at least.
    fn wrap_condition(&mut self, start: usize, end: usize, whens: [Option<String>; 2]) {
        let closer = match whens {
            [Some(falsy), Some(truthy)] => format!(") ? ({truthy}) : !({falsy}))"),
            [Some(falsy), None] => format!(") || !({falsy}))"),
            [None, truthy] => {
                let truthy = truthy.expect("a condition ends an evaluation one way at least");
                format!(") && ({truthy}))")
            }
        };
        self.wrap_in(start, end, "((".into(), closer);
    }

    // -- manifest helpers ---------------------------------------------------

    fn push_point(
        &mut self,
        id: &str,
        start: usize,
        end: usize,
        kind: PointKind,
        label: Option<String>,
    ) {
        let (line, column) = self.line_column(start);
        self.point_spans
            .insert(id.to_owned(), (kind.clone(), start, end));
        self.manifest.points.push(PointMeta {
            id: id.into(),
            kind,
            file: self.file.into(),
            line,
            column,
            source: self.text(start, end),
            label,
        });
    }

    fn branch<const N: usize>(
        &mut self,
        start: usize,
        end: usize,
        kind: &str,
        alternatives: [(&str, &str); N],
    ) -> Option<String> {
        let id = stable_id(self.file, "branch", start, end, kind);
        let source = self.text(start, end);
        self.branch_with_id(id, start, end, kind, source, alternatives)
    }

    fn branch_with_id<const N: usize>(
        &mut self,
        id: String,
        start: usize,
        _end: usize,
        kind: &str,
        source: String,
        alternatives: [(&str, &str); N],
    ) -> Option<String> {
        if !self.branch_ids.insert(id.clone()) {
            return None;
        }
        let (line, column) = self.line_column(start);
        self.manifest.branches.push(BranchMeta {
            id: id.clone(),
            kind: kind.into(),
            file: self.file.into(),
            line,
            column,
            source,
            alternatives: alternatives
                .into_iter()
                .map(|(suffix, label)| BranchAlternativeMeta {
                    id: format!("{id}:{suffix}"),
                    label: label.into(),
                })
                .collect(),
        });
        Some(id)
    }

    // -- statements ---------------------------------------------------------

    /// Prism makes a statements node only for one statement or more.
    fn statements(&mut self, statements: &StatementsNode<'_>) {
        statements
            .body()
            .iter()
            .for_each(|statement| self.statement(&statement));
    }

    fn statement(&mut self, node: &Node<'_>) {
        let location = node.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let id = stable_id(self.file, "statement", start, end, "");
        if !self.point_ids.insert(id.clone()) {
            return;
        }
        self.push_point(&id, start, end, PointKind::Statement, None);
        let (line, _) = self.line_column(start);
        if let Some(by) = self.modifier_bodies.get(&start).cloned() {
            // Its line proves nothing about it; the decision outcome or loop
            // entry that runs it does.
            self.claimed_lines.insert(line);
            self.implied.entry(by).or_default().hits.push(id);
            return;
        }
        // Ruby's line table counts a statement's first line too, which stands
        // in for the probe in a file loaded without probes -- unless no
        // instruction carries the line: `x = begin` starts executing inside
        // the begin body.
        if self.claimed_lines.insert(line) && !self.starts_later(node) {
            self.lines.insert(line, id.clone());
        }
        let key = self.probe_key(ProbeTarget::Statement { id });
        self.statement_probe(start, end, key);
    }

    /// `s(k); statement`, or `(s(k); expression)` for the body of an endless
    /// method definition, which admits exactly one expression.
    fn statement_probe(&mut self, start: usize, end: usize, key: u64) {
        if self.endless_bodies.contains(&start) {
            self.depth += 1;
            self.edit(start, EditRank::Opener, format!("({}; ", stored(key)));
            self.edit(end, EditRank::Closer, ")".into());
            self.depth -= 1;
        } else {
            self.edit(
                start,
                EditRank::StatementProbe,
                format!("{}; ", stored(key)),
            );
        }
    }

    fn starts_later(&self, node: &Node<'_>) -> bool {
        let value = if let Some(write) = node.as_local_variable_write_node() {
            Some(write.value())
        } else if let Some(write) = node.as_instance_variable_write_node() {
            Some(write.value())
        } else if let Some(write) = node.as_class_variable_write_node() {
            Some(write.value())
        } else if let Some(write) = node.as_global_variable_write_node() {
            Some(write.value())
        } else if let Some(write) = node.as_constant_write_node() {
            Some(write.value())
        } else {
            node.as_multi_write_node().map(|write| write.value())
        };
        // `x = begin ... end` and `x = (\n ... )` start executing inside the
        // value on a later line; Ruby records nothing for the assignment line.
        value.is_some_and(|value| {
            value
                .as_begin_node()
                .is_some_and(|begin| begin.begin_keyword_loc().is_some())
                || value.as_parentheses_node().is_some()
        })
    }

    /// Whether a probe recording only `ids` is left out: the run does not
    /// measure branches, and no statement is proven by any of them.
    fn leaves_out(&self, ids: &[&str]) -> bool {
        !self.branches_measured && !ids.iter().any(|id| self.proving.contains(*id))
    }

    /// Register the body of a modifier as proven by `by`.
    fn modifier_body(&mut self, statements: &StatementsNode<'_>, by: String) {
        // A list has a statement at least, and starts where its first does.
        self.modifier_bodies
            .insert(statements.location().start_offset(), by.clone());
        self.proving.insert(by);
    }

    /// A clause header (`when 1 then`, `elsif b`, `else`) runs its test on
    /// its own line whether or not its body follows, so a body statement
    /// starting on that line proves nothing by the line and takes a probe.
    fn claim_line_at(&mut self, offset: usize) {
        let (line, _) = self.line_column(offset);
        self.claimed_lines.insert(line);
    }

    /// The obligation id of a body's first statement, whose observation
    /// (its own line, or a probe when it shares one) witnesses that the body
    /// ran. `None` for an empty body.
    fn first_statement_id(&self, statements: &Option<StatementsNode<'_>>) -> Option<String> {
        let first = statements
            .as_ref()
            .and_then(|statements| statements.body().iter().next())?;
        let location = first.location();
        Some(stable_id(
            self.file,
            "statement",
            location.start_offset(),
            location.end_offset(),
            "",
        ))
    }

    /// Attach what running a body proves to its first statement, or, for a
    /// body with no statement, to a `hs(k)` probe inserted where the body
    /// would start (`before` and `after` supply the punctuation).
    fn body_proves(
        &mut self,
        statements: &Option<StatementsNode<'_>>,
        ids: Vec<String>,
        offset: usize,
        before: &str,
        after: &str,
    ) {
        match self.first_statement_id(statements) {
            Some(first) => self.implied.entry(first).or_default().hits.extend(ids),
            None => {
                let key = self.probe_key(ProbeTarget::Hits { ids });
                // Closer rank: a guard's `d(...)` wrapper closes at the very
                // offset an empty `in` body starts, and the probe must follow
                // that `))`, not split it.
                self.edit(
                    offset,
                    EditRank::Closer,
                    format!("{before}{RUBY_PROBE_RECEIVER}.hs({key}){after}"),
                );
            }
        }
    }

    // -- decisions ----------------------------------------------------------

    /// Strip parentheses and `!`/`not`, counting the negations.
    fn strip<'n>(&self, node: Node<'n>) -> (Node<'n>, usize) {
        let mut current = node;
        let mut not = 0;
        loop {
            if let Some(parens) = current.as_parentheses_node() {
                let Some(inner) = sole_statement(&parens) else {
                    break;
                };
                current = inner;
                continue;
            }
            let Some(receiver) = negated(&current) else {
                break;
            };
            not += 1;
            current = receiver;
        }
        (current, not)
    }

    fn tree(
        &mut self,
        node: Node<'_>,
        leaves: &mut Vec<(usize, usize, usize)>,
        logicals: &mut Vec<(String, Vec<Vec<usize>>)>,
    ) -> ConditionTree {
        let (operand, not) = self.strip(node);
        let logical: Option<(&str, Node<'_>, Node<'_>, usize)> =
            if let Some(and) = operand.as_and_node() {
                Some((
                    "and",
                    and.left(),
                    and.right(),
                    operand.location().start_offset(),
                ))
            } else if let Some(or) = operand.as_or_node() {
                Some((
                    "or",
                    or.left(),
                    or.right(),
                    operand.location().start_offset(),
                ))
            } else {
                None
            };
        if let Some((op, left, right, offset)) = logical {
            self.tree_logicals.insert(offset);
            let first = leaves.len();
            let left_tree = self.tree(left, leaves, logicals);
            let middle = leaves.len();
            let right_tree = self.tree(right, leaves, logicals);
            logicals.push((
                op.into(),
                vec![(first..middle).collect(), (middle..leaves.len()).collect()],
            ));
            return ConditionTree::Node {
                op: op.into(),
                items: vec![left_tree, right_tree],
                negate: not % 2 == 1,
            };
        }
        let location = operand.location();
        leaves.push((location.start_offset(), location.end_offset(), not));
        ConditionTree::Leaf(leaves.len() - 1)
    }

    /// A decision proven by probes: multi-condition predicates, loop
    /// predicates and pattern guards. Returns the probe key the outcome
    /// wrapper must use.
    fn probe_decision(
        &mut self,
        predicate: Node<'_>,
        kind: &str,
        loop_: Option<LoopTarget>,
        value: Value,
    ) -> Option<u64> {
        let location = predicate.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let id = stable_id(self.file, "decision", start, end, kind);
        let entered = loop_.as_ref().map_or("", |target| target.entered.as_str());
        if self.leaves_out(&[
            &format!("{id}:outcome:true"),
            &format!("{id}:outcome:false"),
            entered,
        ]) {
            return None;
        }
        if !self.decision_ids.insert(id.clone()) {
            return None;
        }
        let mut leaves = Vec::new();
        let mut logicals = Vec::new();
        let tree = self.tree(predicate, &mut leaves, &mut logicals);
        let conditions = leaves
            .iter()
            .map(|(leaf_start, leaf_end, not)| {
                let text = self.text(*leaf_start, *leaf_end);
                if not % 2 == 1 {
                    format!("!{text}")
                } else {
                    text
                }
            })
            .collect::<Vec<_>>();
        let (line, column) = self.line_column(start);
        let source = self.text(start, end);
        self.manifest.decisions.push(DecisionMeta {
            id: id.clone(),
            file: self.file.into(),
            line,
            column,
            source: source.clone(),
            conditions,
            kind: kind.into(),
        });
        let outcome_id = format!("{id}:outcome");
        self.branch_with_id(
            outcome_id.clone(),
            start,
            end,
            kind,
            source,
            [("true", "true"), ("false", "false")],
        );
        let mut derived = Vec::new();
        for (op, groups) in logicals {
            // The logical branch lives on the right operand's range.
            let right_leaf = groups[1].first().copied().unwrap_or(0);
            let (right_start, right_end, _) = leaves[right_leaf];
            if let Some(branch_id) = self.branch(
                right_start,
                right_end,
                &format!("logical-{op}"),
                [
                    ("short-circuit", "short-circuited"),
                    ("evaluated", "right operand evaluated"),
                ],
            ) {
                derived.push(DerivedLogical {
                    previous_leaves: groups[0].clone(),
                    operand_leaves: groups[1].clone(),
                    short_circuit: format!("{branch_id}:short-circuit"),
                    evaluated: format!("{branch_id}:evaluated"),
                });
            }
        }
        let not = leaves
            .iter()
            .map(|(_, _, not)| not % 2 == 1)
            .collect::<Vec<_>>();
        let width = leaves.len();
        let ends = (value == Value::Truth)
            .then(|| condition_ends(&tree, &not))
            .flatten();
        let until = loop_.as_ref().map(|target| target.until);
        let key = self.probe_key(ProbeTarget::Decision {
            id,
            width,
            not,
            tree,
            outcome_true: format!("{outcome_id}:true"),
            outcome_false: format!("{outcome_id}:false"),
            logical: derived,
            loop_,
        });
        // What an evaluation with this outcome stores: a loop's predicate
        // also says that the loop goes into its body, or is left.
        let mut number = key;
        let mut seen = |(_, outcome): (u64, bool)| {
            number += 1;
            match until {
                Some(until) if until != outcome => {
                    format!("{}; {}", looping(key, true), stored(number))
                }
                Some(_) => format!("{RUBY_PROBE_RECEIVER}.z({key}); {}", stored(number)),
                None => stored(number),
            }
        };
        self.depth += 1;
        if let Some(ends) = ends {
            // Each condition is reached one way, so the one that decides the
            // outcome names every value before it.
            self.depth += 1;
            leaves
                .iter()
                .zip(ends)
                .for_each(|((leaf_start, leaf_end, _), whens)| {
                    let whens = whens.map(|end| end.map(&mut seen));
                    self.wrap_condition(*leaf_start, *leaf_end, whens);
                });
            self.depth -= 1;
        } else {
            let method = match until {
                None => "d",
                Some(false) => "w",
                Some(true) => "u",
            };
            self.wrap(
                start,
                end,
                format!("{RUBY_PROBE_RECEIVER}.{method}({key}, ("),
            );
            self.depth += 1;
            leaves
                .iter()
                .enumerate()
                .for_each(|(index, (leaf_start, leaf_end, _))| {
                    // Save the prefix in the argument list, on Ruby's own
                    // stack, before this operand can recurse.
                    let before = if index == 0 {
                        "0".to_owned()
                    } else {
                        format!("{RUBY_PROBE_RECEIVER}.b({key})")
                    };
                    self.wrap(
                        *leaf_start,
                        *leaf_end,
                        format!("{RUBY_PROBE_RECEIVER}.c({key}, {index}, {before}, ("),
                    );
                });
            self.depth -= 1;
        }
        self.depth -= 1;
        Some(key)
    }

    /// A single-condition `if`/`unless`/ternary decision: the first statement
    /// of each arm witnesses its outcome, so the predicate is probed only
    /// where an arm has none.
    fn lone_decision(&mut self, predicate: Node<'_>, kind: &str, proof: DecisionProof) {
        let location = predicate.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let id = stable_id(self.file, "decision", start, end, kind);
        if !self.decision_ids.insert(id.clone()) {
            return;
        }
        let (operand, not) = self.strip(predicate);
        let operand_location = operand.location();
        let mut condition = self.text(
            operand_location.start_offset(),
            operand_location.end_offset(),
        );
        if not % 2 == 1 {
            condition = format!("!{condition}");
        }
        let (line, column) = self.line_column(start);
        let source = self.text(start, end);
        self.manifest.decisions.push(DecisionMeta {
            id: id.clone(),
            file: self.file.into(),
            line,
            column,
            source: source.clone(),
            conditions: vec![condition],
            kind: kind.into(),
        });
        let outcome_id = format!("{id}:outcome");
        self.branch_with_id(
            outcome_id.clone(),
            start,
            end,
            kind,
            source,
            [("true", "true"), ("false", "false")],
        );
        // Both arms have a statement: each
        // arm's first statement witnesses its outcome. Otherwise the
        // predicate is probed -- one call per evaluation, no condition
        // wrapper, because a lone condition's value is the outcome.
        if !proof.true_statements.is_empty() && !proof.false_statements.is_empty() {
            for (statements, value) in [
                (&proof.true_statements, true),
                (&proof.false_statements, false),
            ] {
                // Not empty: both arms were checked above.
                statements.iter().for_each(|statement| {
                    self.implied
                        .entry(statement.clone())
                        .or_default()
                        .decisions
                        .push(ImpliedDecision {
                            id: id.clone(),
                            value,
                            outcome: format!("{outcome_id}:{value}"),
                        });
                });
            }
        } else if !self.leaves_out(&[
            &format!("{outcome_id}:true"),
            &format!("{outcome_id}:false"),
        ]) {
            let key = self.probe_key(ProbeTarget::Decision {
                id,
                width: 1,
                not: vec![not % 2 == 1],
                tree: ConditionTree::Leaf(0),
                outcome_true: format!("{outcome_id}:true"),
                outcome_false: format!("{outcome_id}:false"),
                logical: Vec::new(),
                loop_: None,
            });
            self.depth += 1;
            self.wrap_condition(
                operand_location.start_offset(),
                operand_location.end_offset(),
                [Some(stored(key + 1)), Some(stored(key + 2))],
            );
            self.depth -= 1;
        }
    }

    /// Outcome ids of a decision before it is registered, so a modifier body
    /// can be tied to the outcome that runs it.
    fn decision_outcomes(&self, predicate: &Node<'_>, kind: &str) -> (String, String) {
        let location = predicate.location();
        let id = stable_id(
            self.file,
            "decision",
            location.start_offset(),
            location.end_offset(),
            kind,
        );
        (format!("{id}:outcome:true"), format!("{id}:outcome:false"))
    }

    /// The first statements of every arm after `subsequent` in an `if`
    /// chain, which together witness the false outcome of the arm before
    /// them; `None` when an arm is empty or the chain has no final `else`.
    fn chain_false_statements(&self, subsequent: Option<Node<'_>>) -> Option<Vec<String>> {
        let mut ids = Vec::new();
        let mut current = subsequent;
        loop {
            let node = current?;
            // What follows an `if` is an `elsif` or an `else`.
            let Some(elsif) = node.as_if_node() else {
                let else_node = node
                    .as_else_node()
                    .expect("what follows an if is an elsif or an else");
                ids.push(self.first_statement_id(&else_node.statements())?);
                return Some(ids);
            };
            ids.push(self.first_statement_id(&elsif.statements())?);
            current = elsif.subsequent();
        }
    }

    /// `Some(truthiness)` for a predicate Ruby folds at compile time: a
    /// `true`, `false` or `nil` literal, or a numeric, string or symbol
    /// literal, possibly parenthesised. Ruby emits neither a branch nor the
    /// dead arm for these.
    fn literal_truth(&self, predicate: Node<'_>) -> Option<bool> {
        let mut node = predicate;
        loop {
            let inner = node.as_parentheses_node().and_then(|parens| {
                // Prism holds what parentheses hold, when they hold anything,
                // as a list of one statement or more.
                const HELD: &str = "parentheses hold a list of statements";
                let statements = parens.body()?.as_statements_node().expect(HELD);
                let mut iter = statements.body().iter();
                let only = iter.next().expect(HELD);
                iter.next().is_none().then_some(only)
            });
            match inner {
                Some(inner) => node = inner,
                None => break,
            }
        }
        if node.as_true_node().is_some()
            || node.as_integer_node().is_some()
            || node.as_float_node().is_some()
            || node.as_rational_node().is_some()
            || node.as_imaginary_node().is_some()
            || node.as_string_node().is_some()
            || node.as_symbol_node().is_some()
        {
            Some(true)
        } else if node.as_false_node().is_some() || node.as_nil_node().is_some() {
            Some(false)
        } else if let Some(and) = node.as_and_node() {
            // Ruby folds `x and false` the same way: the then arm is never
            // compiled and reports no branch, while `x` still runs.
            match (
                self.literal_truth(and.left()),
                self.literal_truth(and.right()),
            ) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            }
        } else if let Some(or) = node.as_or_node() {
            match (
                self.literal_truth(or.left()),
                self.literal_truth(or.right()),
            ) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            }
        } else {
            None
        }
    }

    fn is_compound(&self, predicate: Node<'_>) -> bool {
        let (operand, _) = self.strip(predicate);
        operand.as_and_node().is_some() || operand.as_or_node().is_some()
    }

    /// `predicate` is called twice because Prism nodes are handles that
    /// cannot be copied; every call returns the same node.
    fn predicate_decision<'n>(
        &mut self,
        predicate: impl Fn() -> Node<'n>,
        kind: &str,
        proof: DecisionProof,
    ) {
        if self.is_compound(predicate()) {
            self.probe_decision(predicate(), kind, None, Value::Truth);
        } else {
            self.lone_decision(predicate(), kind, proof);
        }
    }

    // -- constructs ---------------------------------------------------------

    fn if_node(&mut self, node: &IfNode<'_>, kind: &str) {
        self.predicate_probe(&node.predicate(), true);
        if kind == "ternary" {
            // A ternary's arms are expressions, not statements; it has both.
            self.expression_lists.extend(
                arm_statements(node)
                    .into_iter()
                    .map(|statements| statements.location().start_offset()),
            );
        } else {
            // `x if c`: the body precedes the keyword and shares its line
            // with the modifier statement, so the true outcome proves it.
            let modified = node.statements().filter(|statements| {
                statements.location().start_offset() < node.predicate().location().start_offset()
            });
            if let Some(body) = modified {
                self.modifier_body(&body, self.decision_outcomes(&node.predicate(), kind).0);
            }
            self.claim_line_at(node.predicate().location().end_offset());
            if let Some(subsequent) = node.subsequent()
                && let Some(else_node) = subsequent.as_else_node()
            {
                self.claim_line_at(else_node.else_keyword_loc().end_offset());
            }
        }
        let proof = if kind == "ternary" {
            // Arms are expressions, not statements: nothing to derive from.
            DecisionProof::default()
        } else {
            DecisionProof {
                true_statements: self
                    .first_statement_id(&node.statements())
                    .into_iter()
                    .collect(),
                false_statements: self
                    .chain_false_statements(node.subsequent())
                    .unwrap_or_default(),
            }
        };
        self.predicate_decision(|| node.predicate(), kind, proof);
    }

    fn unless_node(&mut self, node: &UnlessNode<'_>) {
        self.predicate_probe(&node.predicate(), true);
        let modified = node.statements().filter(|statements| {
            statements.location().start_offset() < node.predicate().location().start_offset()
        });
        if let Some(body) = modified {
            let (_, falsy) = self.decision_outcomes(&node.predicate(), "unless");
            self.modifier_body(&body, falsy);
        }
        self.claim_line_at(node.predicate().location().end_offset());
        if let Some(else_node) = node.else_clause() {
            self.claim_line_at(else_node.else_keyword_loc().end_offset());
        }
        // `unless` runs `then` when the predicate is falsy.
        let proof = DecisionProof {
            true_statements: node
                .else_clause()
                .and_then(|else_node| self.first_statement_id(&else_node.statements()))
                .into_iter()
                .collect(),
            false_statements: self
                .first_statement_id(&node.statements())
                .into_iter()
                .collect(),
        };
        self.predicate_decision(|| node.predicate(), "unless", proof);
    }

    fn loop_node(
        &mut self,
        location: &Location<'_>,
        predicate: Node<'_>,
        statements: Option<StatementsNode<'_>>,
        begin_modifier: bool,
        until: bool,
    ) {
        let kind = if until { "until" } else { "while" };
        self.predicate_probe(&predicate, false);
        let (start, end) = (location.start_offset(), location.end_offset());
        let loop_target = if begin_modifier {
            // `begin ... end while` always enters the body once.
            None
        } else {
            self.branch(
                start,
                end,
                kind,
                [("zero", "zero iterations"), ("entered", "entered")],
            )
            .map(|id| LoopTarget {
                zero: format!("{id}:zero"),
                entered: format!("{id}:entered"),
                id,
                until,
            })
        };
        // `x while c` runs its body exactly when the loop is entered; any
        // other body statement is proven like a statement.
        if let Some(target) = &loop_target
            && let Some(body) = statements.filter(|statements| {
                statements.location().start_offset() < predicate.location().start_offset()
            })
        {
            self.modifier_body(&body, target.entered.clone());
        }
        self.probe_decision(predicate, kind, loop_target, Value::Truth);
    }

    fn for_node(&mut self, node: &ForNode<'_>) {
        let location = node.location();
        let Some(id) = self.branch(
            location.start_offset(),
            location.end_offset(),
            "for",
            [("zero", "zero iterations"), ("entered", "entered")],
        ) else {
            return;
        };
        if self.leaves_out(&[&format!("{id}:zero"), &format!("{id}:entered")]) {
            return;
        }
        let key = self.probe_key(ProbeTarget::For {
            zero: format!("{id}:zero"),
            entered: format!("{id}:entered"),
            id: id.clone(),
        });
        let collection = node.collection().location();
        self.depth += 1;
        self.wrap(
            collection.start_offset(),
            collection.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.f({key}, ("),
        );
        self.depth -= 1;
        match node
            .statements()
            .and_then(|statements| statements.body().iter().next())
        {
            Some(first) => self.edit(
                first.location().start_offset(),
                EditRank::StatementProbe,
                format!("{}; {}; ", looping(key, false), stored(key)),
            ),
            None => {
                self.manifest.unmeasured.push(format!("{id}:entered"));
                self.manifest.unmeasured.push(format!("{id}:zero"));
            }
        }
    }

    /// `items.each { ... }` and friends: Ruby's loops are usually method
    /// calls with a block. The receiver is wrapped like a `for` collection
    /// and the block body gets the entry probe, so zero-versus-entered is
    /// exact for every iterator in [`ITERATORS`].
    fn iterator_loop(
        &mut self,
        node: &CallNode<'_>,
        receiver: &Node<'_>,
        block: &ruby_prism::BlockNode<'_>,
    ) {
        let location = node.location();
        let name = String::from_utf8_lossy(node.name().as_slice()).into_owned();
        let Some(id) = self.branch(
            location.start_offset(),
            location.end_offset(),
            &format!("iterator-{}", name.trim_end_matches(['?', '!'])),
            [("zero", "zero iterations"), ("entered", "entered")],
        ) else {
            return;
        };
        let first =
            body_statements(block.body()).and_then(|statements| statements.body().iter().next());
        let Some(first) = first else {
            // An empty block never enters; both alternatives stay declared
            // but nothing can witness them.
            self.manifest.unmeasured.push(format!("{id}:entered"));
            self.manifest.unmeasured.push(format!("{id}:zero"));
            return;
        };
        if self.leaves_out(&[&format!("{id}:zero"), &format!("{id}:entered")]) {
            return;
        }
        let key = self.probe_key(ProbeTarget::For {
            zero: format!("{id}:zero"),
            entered: format!("{id}:entered"),
            id,
        });
        let receiver_location = receiver.location();
        self.depth += 1;
        self.wrap(
            receiver_location.start_offset(),
            receiver_location.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.f({key}, ("),
        );
        self.depth -= 1;
        self.edit(
            first.location().start_offset(),
            EditRank::StatementProbe,
            format!("{}; {}; ", looping(key, false), stored(key)),
        );
    }

    fn case_node(&mut self, node: &CaseNode<'_>) {
        let (start, end) = (node.location().start_offset(), node.location().end_offset());
        // Known up front so that every clause selection also proves "some
        // clause matched" for a `case` without `else`.
        let no_match_id = node
            .else_clause()
            .is_none()
            .then(|| stable_id(self.file, "branch", start, end, "case-no-match"));
        // An explicit `else` is missed whenever a clause before it is selected.
        let else_id = node.else_clause().map(|else_node| {
            stable_id(
                self.file,
                "branch",
                else_node.location().start_offset(),
                else_node.location().end_offset(),
                "case-else",
            )
        });
        let mut clause_ids = Vec::new();
        // A case has a `when` at least.
        let all = node
            .conditions()
            .iter()
            .enumerate()
            .try_for_each(|(index, condition)| {
                let when = condition.as_when_node().expect(WHEN);
                let id = self.branch(
                    when.location().start_offset(),
                    when.location().end_offset(),
                    &format!("case-when-{index}"),
                    [("missed", "not selected"), ("selected", "selected")],
                )?;
                let proven =
                    self.clause_proof(&id, &clause_ids, no_match_id.as_deref(), else_id.as_deref());
                // An empty body gets its probe after `then`, or as a `then` of
                // its own after the last condition.
                let (offset, before) = match when.then_keyword_loc() {
                    Some(then) => (then.end_offset(), " "),
                    None => {
                        let last = when.conditions().iter().last();
                        let last = last.expect("a when has a condition");
                        (last.location().end_offset(), " then ")
                    }
                };
                self.claim_line_at(offset);
                self.body_proves(&when.statements(), proven, offset, before, "");
                clause_ids.push(id);
                Some(())
            });
        if all.is_none() {
            return;
        }
        match node.else_clause() {
            Some(else_node) => {
                let id = self
                    .branch(
                        else_node.location().start_offset(),
                        else_node.location().end_offset(),
                        "case-else",
                        [("missed", "not selected"), ("selected", "selected")],
                    )
                    .expect("an else follows its case's first clause, registered fresh above");
                let proven = self.clause_proof(&id, &clause_ids, None, None);
                self.claim_line_at(else_node.else_keyword_loc().end_offset());
                self.body_proves(
                    &else_node.statements(),
                    proven,
                    else_node.else_keyword_loc().end_offset(),
                    " ",
                    "",
                );
            }
            None => {
                let id = self
                    .branch(
                        start,
                        end,
                        "case-no-match",
                        [
                            ("matched", "some clause matched"),
                            ("unmatched", "no clause matched"),
                        ],
                    )
                    .expect("a case is registered with its first clause, fresh above");
                // Ruby 3.4+: an `else` of Supercov's own, whose only
                // statement is the probe, runs exactly when no clause
                // matched and leaves the value nil as before.
                self.no_match_probe(&id, &clause_ids, node.end_keyword_loc().start_offset());
            }
        }
    }

    /// What selecting a clause proves: itself selected, every earlier clause
    /// tested and missed, the explicit `else` missed, and for a `case`
    /// without `else` that a clause matched.
    fn clause_proof(
        &self,
        id: &str,
        earlier: &[String],
        no_match_id: Option<&str>,
        else_id: Option<&str>,
    ) -> Vec<String> {
        let mut ids = vec![format!("{id}:selected")];
        ids.extend(earlier.iter().map(|clause| format!("{clause}:missed")));
        if let Some(no_match) = no_match_id {
            ids.push(format!("{no_match}:matched"));
        }
        if let Some(else_id) = else_id {
            ids.push(format!("{else_id}:missed"));
        }
        ids
    }

    fn no_match_probe(&mut self, id: &str, clauses: &[String], end_keyword: usize) {
        let mut ids = vec![format!("{id}:unmatched")];
        ids.extend(clauses.iter().map(|clause| format!("{clause}:missed")));
        if self.leaves_out(&ids.iter().map(String::as_str).collect::<Vec<_>>()) {
            return;
        }
        let key = self.probe_key(ProbeTarget::Hits { ids });
        self.edit(
            end_keyword,
            EditRank::StatementProbe,
            format!("else {RUBY_PROBE_RECEIVER}.hs({key}); "),
        );
    }

    /// A `case ... in` with no `else` raises NoMatchingPatternError -- or
    /// its NoMatchingPatternKeyError subclass -- naming the last pattern it
    /// tried. An inserted `else` would swallow that and return nil, so the
    /// case is wrapped instead: the original exception is re-raised as it
    /// was, and counted as "no pattern matched" only when this case raised
    /// it, at its own line, rather than a nested one.
    fn no_match_rescue(&mut self, id: &str, clauses: &[String], start: usize, end: usize) {
        let mut ids = vec![format!("{id}:unmatched")];
        ids.extend(clauses.iter().map(|clause| format!("{clause}:missed")));
        if self.leaves_out(&ids.iter().map(String::as_str).collect::<Vec<_>>()) {
            return;
        }
        let key = self.probe_key(ProbeTarget::Hits { ids });
        let (line, _) = self.line_column(start);
        self.edit(start, EditRank::Opener, "begin; ".into());
        self.edit(
            end,
            EditRank::Closer,
            format!(
                "; rescue ::NoMatchingPatternError; {RUBY_PROBE_RECEIVER}.hs({key}) if \
                 $!.backtrace_locations&.first&.then {{ |l| l.lineno == {line} && l.path == __FILE__ }}; \
                 raise; end"
            ));
    }

    fn case_match_node(&mut self, node: &CaseMatchNode<'_>) {
        let (start, end) = (node.location().start_offset(), node.location().end_offset());
        let no_match_id = node
            .else_clause()
            .is_none()
            .then(|| stable_id(self.file, "branch", start, end, "case-no-match"));
        // An explicit `else` is missed whenever a clause before it is selected.
        let else_id = node.else_clause().map(|else_node| {
            stable_id(
                self.file,
                "branch",
                else_node.location().start_offset(),
                else_node.location().end_offset(),
                "case-else",
            )
        });
        let mut clause_ids = Vec::new();
        // A case has a `in` at least.
        let all = node
            .conditions()
            .iter()
            .enumerate()
            .try_for_each(|(index, condition)| {
                let in_node = condition.as_in_node().expect(IN);
                let id = self.branch(
                    in_node.location().start_offset(),
                    in_node.location().end_offset(),
                    &format!("case-in-{index}"),
                    [("missed", "not selected"), ("selected", "selected")],
                )?;
                let proven =
                    self.clause_proof(&id, &clause_ids, no_match_id.as_deref(), else_id.as_deref());
                let (offset, before) = match in_node.then_loc() {
                    Some(then) => (then.end_offset(), " "),
                    None => (in_node.pattern().location().end_offset(), " then "),
                };
                self.claim_line_at(offset);
                self.body_proves(&in_node.statements(), proven, offset, before, "");
                clause_ids.push(id);
                // A guard is a decision of its own; Ruby reports no branch key
                // for it, so it is always probe-driven.
                let pattern = in_node.pattern();
                if let Some(guard) = pattern.as_if_node() {
                    self.guard_nodes.insert(pattern.location().start_offset());
                    self.probe_decision(guard.predicate(), "in-guard", None, Value::Truth);
                } else if let Some(guard) = pattern.as_unless_node() {
                    self.guard_nodes.insert(pattern.location().start_offset());
                    self.probe_decision(guard.predicate(), "in-guard-unless", None, Value::Truth);
                }
                Some(())
            });
        if all.is_none() {
            return;
        }
        match node.else_clause() {
            Some(else_node) => {
                let id = self
                    .branch(
                        else_node.location().start_offset(),
                        else_node.location().end_offset(),
                        "case-else",
                        [("missed", "not selected"), ("selected", "selected")],
                    )
                    .expect("an else follows its case's first clause, registered fresh above");
                let proven = self.clause_proof(&id, &clause_ids, None, None);
                self.claim_line_at(else_node.else_keyword_loc().end_offset());
                self.body_proves(
                    &else_node.statements(),
                    proven,
                    else_node.else_keyword_loc().end_offset(),
                    " ",
                    "",
                );
            }
            None => {
                let id = self
                    .branch(
                        start,
                        end,
                        "case-no-match",
                        [
                            ("matched", "some pattern matched"),
                            ("unmatched", "no pattern matched"),
                        ],
                    )
                    .expect("a case is registered with its first clause, fresh above");
                self.no_match_rescue(&id, &clause_ids, start, end);
            }
        }
    }

    fn safe_navigation(&mut self, node: &CallNode<'_>, receiver: &Node<'_>) {
        let location = node.location();
        let Some(id) = self.branch(
            location.start_offset(),
            location.end_offset(),
            "safe-navigation",
            [("nil", "receiver nil"), ("called", "method called")],
        ) else {
            return;
        };
        // The receiver's value decides, so the receiver is probed.
        if self.leaves_out(&[&format!("{id}:nil"), &format!("{id}:called")]) {
            return;
        }
        let key = self.probe_key(ProbeTarget::SafeNavigation {
            nil: format!("{id}:nil"),
            called: format!("{id}:called"),
        });
        let receiver = receiver.location();
        self.depth += 1;
        self.wrap(
            receiver.start_offset(),
            receiver.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.n({key}, ("),
        );
        self.depth -= 1;
    }

    /// `&&` and `||` used as a value: the left operand is read as a boolean,
    /// whatever the operator returns, so a compound one is a decision as much
    /// as an `if`'s condition is -- `(a && b) || fallback`, `a || b ||
    /// default`. The right is a value, judged as one in its turn. A `!` reads
    /// its operand as a boolean too. Inside the operand's own logical probe.
    fn value_decision<'n>(&mut self, operand: impl Fn() -> Node<'n>) {
        if !self.is_compound(operand()) {
            return;
        }
        let (root, _) = self.strip(operand());
        if self.tree_logicals.contains(&root.location().start_offset()) {
            return;
        }
        self.depth += 1;
        self.probe_decision(operand(), "value", None, Value::Kept);
        self.depth -= 1;
    }

    fn value_logical(&mut self, op: &str, left: &Node<'_>, node_start: usize, node_end: usize) {
        let Some(id) = self.branch(
            node_start,
            node_end,
            &format!("logical-{op}"),
            [
                ("short-circuit", "short-circuited"),
                ("evaluated", "right operand evaluated"),
            ],
        ) else {
            return;
        };
        if self.leaves_out(&[&format!("{id}:short-circuit"), &format!("{id}:evaluated")]) {
            return;
        }
        let key = self.probe_key(ProbeTarget::Logical {
            op: op.into(),
            short_circuit: format!("{id}:short-circuit"),
            evaluated: format!("{id}:evaluated"),
        });
        let left = left.location();
        self.depth += 1;
        self.wrap(
            left.start_offset(),
            left.end_offset(),
            format!("{RUBY_PROBE_RECEIVER}.l({key}, ("),
        );
        self.depth -= 1;
    }

    /// `x ||= v` / `x &&= v`. A variable target can be re-read without side
    /// effects, so the whole expression becomes `(l(k, x); x ||= v)`; other
    /// targets only get the evaluated side.
    fn op_assign(
        &mut self,
        op: &str,
        node_start: usize,
        node_end: usize,
        name: Option<&[u8]>,
        value: &Node<'_>,
    ) {
        let Some(id) = self.branch(
            node_start,
            node_end,
            &format!("{op}-assign"),
            [
                ("short-circuit", "assignment skipped"),
                ("evaluated", "value evaluated and assigned"),
            ],
        ) else {
            return;
        };
        if self.leaves_out(&[&format!("{id}:short-circuit"), &format!("{id}:evaluated")]) {
            return;
        }
        match name {
            Some(name) => {
                let key = self.probe_key(ProbeTarget::Logical {
                    op: op.into(),
                    short_circuit: format!("{id}:short-circuit"),
                    evaluated: format!("{id}:evaluated"),
                });
                let name = String::from_utf8_lossy(name);
                self.depth += 1;
                self.edit(
                    node_start,
                    EditRank::Opener,
                    format!("({RUBY_PROBE_RECEIVER}.l({key}, {name}); "),
                );
                self.edit(node_end, EditRank::Closer, ")".into());
                self.depth -= 1;
            }
            None => {
                // `(pre(k); recv[i] ||= (es(k); v))`: the target is evaluated
                // exactly once, as before; arrivals and right-side starts are
                // counted per phase and their difference is the skipped side.
                let key = self.probe_key(ProbeTarget::Arrival {
                    short_circuit: format!("{id}:short-circuit"),
                    evaluated: format!("{id}:evaluated"),
                });
                let value_location = value.location();
                self.depth += 1;
                self.edit(
                    node_start,
                    EditRank::Opener,
                    format!("({RUBY_PROBE_RECEIVER}.pre({key}); "),
                );
                self.edit(node_end, EditRank::Closer, ")".into());
                self.depth += 1;
                self.edit(
                    value_location.start_offset(),
                    EditRank::Opener,
                    format!("({RUBY_PROBE_RECEIVER}.es({key}); "),
                );
                self.edit(value_location.end_offset(), EditRank::Closer, ")".into());
                self.depth -= 2;
            }
        }
    }

    // -- exception flow -----------------------------------------------------

    /// `begin`/`rescue`/`else`/`ensure` in any host: explicit `begin`, a
    /// method body, or a `do` block. `close` is where the closing keyword
    /// lives, which is where the propagation clause is inserted when the
    /// construct has no `else` or `ensure`.
    fn begin_node(&mut self, node: &BeginNode<'_>) {
        let has_rescue = node.rescue_clause().is_some();
        let has_ensure = node.ensure_clause().is_some();
        if !has_rescue && !has_ensure {
            return;
        }
        let location = node.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let Some(id) = self.branch(
            start,
            end,
            "begin",
            [
                ("success", "body completed"),
                ("raised", "exception raised"),
            ],
        ) else {
            return;
        };
        let mut handlers = Vec::new();
        let mut handler_edits = Vec::new();
        let mut rescue = node.rescue_clause();
        let mut index = 0;
        while let Some(clause) = rescue {
            let clause_location = clause.location();
            let handler_id = self
                .branch(
                    clause_location.start_offset(),
                    clause_location.end_offset(),
                    &format!("rescue-{index}"),
                    [("missed", "not selected"), ("selected", "selected")],
                )
                .expect("a handler follows its begin's branch, registered fresh above");
            handlers.push(HandlerTarget {
                missed: format!("{handler_id}:missed"),
                selected: format!("{handler_id}:selected"),
                id: handler_id,
            });
            handler_edits.push(self.handler_probe_position(&clause));
            rescue = clause.subsequent();
            index += 1;
        }
        let key = self.probe_key(ProbeTarget::Try {
            success: format!("{id}:success"),
            raised: format!("{id}:raised"),
            id: id.clone(),
            handlers,
        });
        for (index, (offset, leading)) in handler_edits.into_iter().enumerate() {
            let text = if leading {
                format!("; {RUBY_PROBE_RECEIVER}.h({key}, {index})")
            } else {
                format!("{RUBY_PROBE_RECEIVER}.h({key}, {index}); ")
            };
            self.edit(offset, EditRank::StatementProbe, text);
        }
        // Propagation clause: after every user clause, before else/ensure/end.
        // Prism closes every `begin`, explicit or a body's, with its `end`.
        let offset = node
            .else_clause()
            .map(|clause| clause.else_keyword_loc().start_offset())
            .or_else(|| {
                node.ensure_clause()
                    .map(|clause| clause.ensure_keyword_loc().start_offset())
            })
            .unwrap_or_else(|| {
                node.end_keyword_loc()
                    .expect("a begin ends with `end`")
                    .start_offset()
            });
        self.edit(
            offset,
            EditRank::Clause,
            format!("rescue Exception => __supercov_e; {RUBY_PROBE_RECEIVER}.p({key}); raise; "),
        );
        // Completion: the else clause runs only after a completed body.
        if let Some(else_clause) = node.else_clause() {
            match else_clause
                .statements()
                .and_then(|statements| statements.body().iter().next())
            {
                Some(first) => self.edit(
                    first.location().start_offset(),
                    EditRank::StatementProbe,
                    format!("{RUBY_PROBE_RECEIVER}.ok0({key}); "),
                ),
                None => self.edit(
                    else_clause.else_keyword_loc().end_offset(),
                    EditRank::StatementProbe,
                    format!(" {RUBY_PROBE_RECEIVER}.ok0({key});"),
                ),
            }
            return;
        }
        let last = node
            .statements()
            .and_then(|statements| statements.body().iter().last());
        match last {
            Some(last) => {
                if !self.completion_probe(last, key) {
                    self.manifest.unmeasured.push(format!("{id}:success"));
                    let (line, _) = self.line_column(start);
                    self.begin_unmeasured.push((id, line));
                }
            }
            None => {
                self.manifest.unmeasured.push(format!("{id}:success"));
                let (line, _) = self.line_column(start);
                self.begin_unmeasured.push((id, line));
            }
        }
    }

    /// Where the handler-entry probe goes: before the first body statement,
    /// or right after the clause header when the body is empty.
    fn handler_probe_position(&self, clause: &RescueNode<'_>) -> (usize, bool) {
        if let Some(first) = clause
            .statements()
            .and_then(|statements| statements.body().iter().next())
        {
            return (first.location().start_offset(), false);
        }
        let offset = if let Some(then_keyword) = clause.then_keyword_loc() {
            then_keyword.end_offset()
        } else if let Some(reference) = clause.reference() {
            reference.location().end_offset()
        } else if let Some(last) = clause.exceptions().iter().last() {
            last.location().end_offset()
        } else {
            clause.keyword_loc().end_offset()
        };
        (offset, true)
    }

    /// True for an expression whose own value can be a jump: a `return`,
    /// `break`, `next`, `redo` or `retry`, or an `if`, `unless`, ternary,
    /// `case` or nested `begin` with an arm that ends in one. Such an
    /// expression may not be wrapped. Ruby rejects the parenthesised form
    /// outright when every arm is a jump ("void value expression"), and when
    /// only some arms are, passing it as an argument -- which is what a
    /// wrapper does -- makes the compiler miscount its stack ("argument stack
    /// underflow") for shapes that are hard to predict. Its arms are probed
    /// instead. A jump reached through a block, a loop or `&&`/`||` belongs to
    /// that construct rather than to this expression's value, and is fine.
    fn jump_exposed(&self, node: &Node<'_>) -> bool {
        if Self::is_jump(node) {
            return true;
        }
        if let Some(if_node) = node.as_if_node() {
            let else_exposed = match if_node.subsequent() {
                Some(subsequent) => match subsequent.as_else_node() {
                    Some(else_node) => self.arm_jump_exposed(else_node.statements()),
                    None => self.jump_exposed(&subsequent),
                },
                None => false,
            };
            return else_exposed || self.arm_jump_exposed(if_node.statements());
        }
        if let Some(unless_node) = node.as_unless_node() {
            let else_exposed = match unless_node.else_clause() {
                Some(else_node) => self.arm_jump_exposed(else_node.statements()),
                None => false,
            };
            return else_exposed || self.arm_jump_exposed(unless_node.statements());
        }
        if let Some(begin) = node.as_begin_node() {
            if self.arm_jump_exposed(begin.statements())
                || begin
                    .else_clause()
                    .is_some_and(|else_node| self.arm_jump_exposed(else_node.statements()))
            {
                return true;
            }
            let mut rescue = begin.rescue_clause();
            while let Some(clause) = rescue {
                if self.arm_jump_exposed(clause.statements()) {
                    return true;
                }
                rescue = clause.subsequent();
            }
            return false;
        }
        if let Some(case_node) = node.as_case_node() {
            return case_node.conditions().iter().any(|condition| {
                let when_node = condition.as_when_node().expect(WHEN);
                self.arm_jump_exposed(when_node.statements())
            }) || case_node
                .else_clause()
                .is_some_and(|else_node| self.arm_jump_exposed(else_node.statements()));
        }
        if let Some(case_node) = node.as_case_match_node() {
            return case_node.conditions().iter().any(|condition| {
                let in_node = condition.as_in_node().expect(IN);
                self.arm_jump_exposed(in_node.statements())
            }) || case_node
                .else_clause()
                .is_some_and(|else_node| self.arm_jump_exposed(else_node.statements()));
        }
        if let Some(parentheses) = node.as_parentheses_node() {
            // Prism gives parentheses statements, or nothing: `(begin; end)`
            // holds a statement that is a `begin`.
            return self.arm_jump_exposed(
                parentheses
                    .body()
                    .and_then(|body| body.as_statements_node()),
            );
        }
        false
    }

    fn arm_jump_exposed(&self, statements: Option<StatementsNode<'_>>) -> bool {
        match statements.and_then(|statements| statements.body().iter().last()) {
            Some(last) => self.jump_exposed(&last),
            None => false,
        }
    }

    /// The expressions to wrap so the construct's normal completion is
    /// observed, or `None` when it cannot be observed at all. A statement that
    /// may not be wrapped is replaced by its arms, of which exactly one runs;
    /// an arm that is missing (an `if` with no `else`, whose fall-through
    /// carries no expression) makes the whole construct unobservable.
    fn probe_targets<'n>(&self, node: Node<'n>) -> Option<Vec<Node<'n>>> {
        if Self::is_jump(&node) {
            return Some(vec![node]);
        }
        if node.as_multi_write_node().is_some()
            || node.as_alias_method_node().is_some()
            || node.as_alias_global_variable_node().is_some()
            || node.as_undef_node().is_some()
        {
            return None;
        }
        if !self.jump_exposed(&node) {
            return Some(vec![node]);
        }
        if let Some(if_node) = node.as_if_node() {
            let mut targets = self.arm_targets(if_node.statements())?;
            match if_node.subsequent() {
                Some(subsequent) => match subsequent.as_else_node() {
                    Some(else_node) => targets.extend(self.arm_targets(else_node.statements())?),
                    None => targets.extend(self.probe_targets(subsequent)?),
                },
                None => return None,
            }
            return Some(targets);
        }
        if let Some(unless_node) = node.as_unless_node() {
            let mut targets = self.arm_targets(unless_node.statements())?;
            let else_node = unless_node.else_clause()?;
            targets.extend(self.arm_targets(else_node.statements())?);
            return Some(targets);
        }
        if let Some(case_node) = node.as_case_node() {
            let mut targets = case_node
                .conditions()
                .iter()
                .map(|condition| {
                    self.arm_targets(condition.as_when_node().expect(WHEN).statements())
                })
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            targets.extend(self.arm_targets(case_node.else_clause()?.statements())?);
            return Some(targets);
        }
        if let Some(case_node) = node.as_case_match_node() {
            let mut targets = case_node
                .conditions()
                .iter()
                .map(|condition| self.arm_targets(condition.as_in_node().expect(IN).statements()))
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            targets.extend(self.arm_targets(case_node.else_clause()?.statements())?);
            return Some(targets);
        }
        if let Some(begin) = node.as_begin_node() {
            let mut targets = match begin.else_clause() {
                Some(else_node) => self.arm_targets(else_node.statements())?,
                None => self.arm_targets(begin.statements())?,
            };
            let mut rescue = begin.rescue_clause();
            while let Some(clause) = rescue {
                targets.extend(self.arm_targets(clause.statements())?);
                rescue = clause.subsequent();
            }
            return Some(targets);
        }
        // `jump_exposed` holds only for a jump or the constructs above, or
        // for parentheses: nothing else reaches this point.
        // Parentheses hold statements (see `jump_exposed`).
        let body = node
            .as_parentheses_node()
            .and_then(|parentheses| parentheses.body())
            .expect("only parentheses holding statements are exposed here");
        self.arm_targets(body.as_statements_node())
    }

    fn arm_targets<'n>(&self, statements: Option<StatementsNode<'n>>) -> Option<Vec<Node<'n>>> {
        let last = statements.and_then(|statements| statements.body().iter().last())?;
        self.probe_targets(last)
    }

    /// Wrap the body's final statement so its normal completion is observed
    /// without changing the value of the construct. Returns false when the
    /// statement has no expression form to wrap (see
    /// [`Collector::jump_exposed`]).
    fn completion_probe(&mut self, last: Node<'_>, key: u64) -> bool {
        // A final `return value if condition` has no expression to wrap on
        // the other path. Observe the return value only after it is computed.
        // If the condition skips the return, the statement evaluates to nil.
        // An exception from either expression skips both probes.
        let arm = last
            .as_if_node()
            .filter(|node| node.subsequent().is_none())
            .and_then(|node| node.statements())
            .or_else(|| {
                last.as_unless_node()
                    .filter(|node| node.else_clause().is_none())
                    .and_then(|node| node.statements())
            });
        if let Some(jump) = arm.and_then(|body| body.body().iter().last())
            && jump
                .as_return_node()
                .and_then(|node| node.arguments())
                .is_some()
        {
            self.wrap_completion(&jump, key);
            self.edit(
                last.location().end_offset(),
                EditRank::Closer,
                format!("; {RUBY_PROBE_RECEIVER}.ok({key}, nil)"),
            );
            return true;
        }
        let Some(targets) = self.probe_targets(last) else {
            return false;
        };
        targets
            .iter()
            .for_each(|target| self.wrap_completion(target, key));
        true
    }

    /// One expression whose completion proves the construct completed.
    fn wrap_completion(&mut self, last: &Node<'_>, key: u64) {
        let location = last.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let arguments = if let Some(node) = last.as_return_node() {
            Some((node.keyword_loc(), node.arguments()))
        } else if let Some(node) = last.as_break_node() {
            Some((node.keyword_loc(), node.arguments()))
        } else {
            last.as_next_node()
                .map(|node| (node.keyword_loc(), node.arguments()))
        };
        if let Some((keyword, arguments)) = arguments {
            match arguments {
                Some(arguments) => {
                    let arguments_location = arguments.location();
                    let multiple = arguments.arguments().iter().count() > 1
                        || arguments
                            .arguments()
                            .iter()
                            .any(|argument| argument.as_splat_node().is_some());
                    let (open, close) = if multiple {
                        // `return a, b` already returns `[a, b]`.
                        (format!("{RUBY_PROBE_RECEIVER}.ok({key}, ["), "])")
                    } else {
                        (format!("{RUBY_PROBE_RECEIVER}.ok({key}, ("), "))")
                    };
                    self.depth += 1;
                    self.edit(arguments_location.start_offset(), EditRank::Opener, open);
                    self.edit(
                        arguments_location.end_offset(),
                        EditRank::Closer,
                        close.into(),
                    );
                    self.depth -= 1;
                }
                None => self.edit(
                    keyword.start_offset(),
                    EditRank::StatementProbe,
                    format!("{RUBY_PROBE_RECEIVER}.ok0({key}); "),
                ),
            }
            return;
        }
        if last.as_redo_node().is_some() || last.as_retry_node().is_some() {
            self.edit(
                start,
                EditRank::StatementProbe,
                format!("{RUBY_PROBE_RECEIVER}.ok0({key}); "),
            );
            return;
        }
        self.depth += 1;
        self.wrap(start, end, format!("{RUBY_PROBE_RECEIVER}.ok({key}, ("));
        self.depth -= 1;
    }

    fn rescue_modifier(&mut self, node: &RescueModifierNode<'_>) {
        let location = node.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let Some(id) = self.branch(
            start,
            end,
            "rescue-modifier",
            [
                ("success", "expression completed"),
                ("raised", "fallback used"),
            ],
        ) else {
            return;
        };
        let key = self.probe_key(ProbeTarget::Try {
            success: format!("{id}:success"),
            raised: format!("{id}:raised"),
            id,
            handlers: Vec::new(),
        });
        let expression = node.expression();
        let fallback_node = node.rescue_expression();
        let fallback = fallback_node.location();
        self.depth += 1;
        if Self::is_jump(&expression) {
            // `return x rescue y` has no value to wrap: probe the jump's
            // argument or the jump itself, as for a body's final statement.
            self.completion_probe(expression, key);
        } else {
            let expression = expression.location();
            self.wrap(
                expression.start_offset(),
                expression.end_offset(),
                format!("{RUBY_PROBE_RECEIVER}.ok({key}, ("),
            );
        }
        if Self::is_jump(&fallback_node) {
            // `rescue next` has no value either: `rescue (hm0(k); next)`.
            self.edit(
                fallback.start_offset(),
                EditRank::Opener,
                format!("({RUBY_PROBE_RECEIVER}.hm0({key}); "),
            );
            self.edit(fallback.end_offset(), EditRank::Closer, ")".into());
        } else {
            self.wrap(
                fallback.start_offset(),
                fallback.end_offset(),
                format!("{RUBY_PROBE_RECEIVER}.hm({key}, ("),
            );
        }
        self.depth -= 1;
    }

    /// A statement that leaves its frame or loop without producing a value.
    fn is_jump(node: &Node<'_>) -> bool {
        node.as_return_node().is_some()
            || node.as_break_node().is_some()
            || node.as_next_node().is_some()
            || node.as_redo_node().is_some()
            || node.as_retry_node().is_some()
    }

    fn def_node(&mut self, node: &DefNode<'_>) {
        let location = node.location();
        let (start, end) = (location.start_offset(), location.end_offset());
        let name = String::from_utf8_lossy(node.name().as_slice()).into_owned();
        let id = stable_id(self.file, "function", start, end, &name);
        if !self.point_ids.insert(id.clone()) {
            return;
        }
        self.push_point(&id, start, end, PointKind::Function, Some(name));
        // The body's first statement runs exactly when the method
        // is entered; a body with none gets a probe after the signature.
        let body_statements = body_statements(node.body());
        let signature_end = node
            .rparen_loc()
            .map(|rparen| rparen.end_offset())
            .or_else(|| {
                node.parameters()
                    .map(|parameters| parameters.location().end_offset())
            })
            .unwrap_or_else(|| node.name_loc().end_offset());
        self.body_proves(&body_statements, vec![id], signature_end, "; ", "");
        if let Some(body) = node.body()
            && let Some(begin) = body.as_begin_node()
        {
            self.begin_node(&begin);
        }
        if node.equal_loc().is_some() {
            // An endless method's body is always a statement list, of one.
            body_statements
                .iter()
                .flat_map(|list| list.body().iter())
                .for_each(|statement| {
                    self.endless_bodies
                        .insert(statement.location().start_offset());
                });
        }
    }

    // -- finishing ----------------------------------------------------------

    /// Remove every insertion inside a `Ractor.new` block. What those probes
    /// alone would have proven -- and what their observations would have
    /// implied -- leaves the denominator, declared at the block; lines stay.
    fn drop_ractor_insertions(
        &mut self,
        pending: Vec<PendingEdit>,
        blocks: &[(usize, usize)],
    ) -> Vec<PendingEdit> {
        let inside = |offset: usize| {
            blocks
                .iter()
                .any(|(start, end)| offset >= *start && offset < *end)
        };
        let (dropped, kept): (Vec<_>, Vec<_>) =
            pending.into_iter().partition(|edit| inside(edit.offset));
        let keys = dropped
            .iter()
            .flat_map(|edit| probe_numbers_in(&edit.text))
            .filter_map(|number| self.probes.range(..=number).next_back())
            .map(|(key, _)| *key)
            .collect::<BTreeSet<_>>();
        // Every key an insertion names is a probe still in the table.
        let targets = self
            .probes
            .extract_if(.., |key, _| keys.contains(key))
            .collect::<BTreeMap<_, _>>();
        // A statement on a line of its own is Ruby's line table's to report.
        let dropped = targets
            .values()
            .flat_map(target_ids)
            .collect::<BTreeSet<_>>();
        self.unprobed = self
            .lines
            .iter()
            .filter(|(_, id)| dropped.contains(*id))
            .map(|(line, id)| (*line, id.clone()))
            .collect();
        let mut unmeasured = probe_obligations_of(&targets);
        unmeasured.retain(|id| !self.unprobed.values().any(|owned| owned == id));
        targets
            .values()
            .flat_map(target_ids)
            .filter_map(|named| self.implied.get(&named))
            .for_each(|implied| {
                unmeasured.extend(implied.hits.iter().map(|id| obligation_of(id)));
                unmeasured.extend(implied.decisions.iter().map(|d| d.id.clone()));
            });
        unmeasured.sort();
        unmeasured.dedup();
        self.manifest.unmeasured.extend(unmeasured);
        // Called with a block at least.
        blocks.iter().for_each(|(start, end)| {
            let (line, _) = self.line_column(*start);
            let source = self
                .text(*start, *end)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            self.manifest.limitations.push(limitation(
                RACTOR_BLOCK_LIMITATION,
                self.file,
                line,
                &source,
                "a Ractor block cannot call Supercov's probes (a non-main Ractor cannot read the probe receiver), so what only a probe could prove inside it is unmeasured; its lines are still counted",
            ));
        });
        kept
    }

    fn finish(mut self) -> RubyFileObligations {
        let mut pending = std::mem::take(&mut self.edits);
        pending.sort_by(|left, right| {
            left.offset
                .cmp(&right.offset)
                .then(left.rank.cmp(&right.rank))
                .then(left.order.cmp(&right.order))
                .then(left.sequence.cmp(&right.sequence))
        });
        let ractor_blocks = std::mem::take(&mut self.ractor_blocks);
        if !ractor_blocks.is_empty() {
            pending = self.drop_ractor_insertions(pending, &ractor_blocks);
        }
        let refined = std::mem::take(&mut self.refine_blocks);
        for edit in &mut pending {
            if refined
                .iter()
                .any(|[start, end]| (*start..*end).contains(&edit.offset))
            {
                edit.text = stores_as_calls(&edit.text);
            }
        }
        let edits = pending
            .into_iter()
            .map(|edit| Edit {
                offset: edit.offset,
                text: edit.text,
            })
            .collect();
        let owned = self.lines.values().collect::<BTreeSet<_>>();
        let points = self.manifest.points.iter().map(|point| &point.id);
        let alternatives = self
            .manifest
            .branches
            .iter()
            .flat_map(|branch| &branch.alternatives)
            .map(|alternative| &alternative.id);
        let probed = points
            .filter(|id| !owned.contains(id))
            .chain(alternatives)
            .cloned()
            .collect();
        if let Some((id, line)) = self.begin_unmeasured.first() {
            let source = self
                .manifest
                .branches
                .iter()
                .find(|branch| &branch.id == id)
                .map(|branch| branch.source.lines().next().unwrap_or_default().to_owned())
                .unwrap_or_default();
            self.manifest.limitations.push(limitation(
                BEGIN_BODY_LIMITATION,
                self.file,
                *line,
                &source,
                "a begin body that is empty, or ends in a statement with no expression form, cannot have its completion observed",
            ));
        }
        self.manifest.unmeasured.sort();
        self.manifest.unmeasured.dedup();
        RubyFileObligations {
            point_spans: std::mem::take(&mut self.point_spans),
            value_sites: std::mem::take(&mut self.value_sites),
            manifest: self.manifest,
            plan: RubyFilePlan {
                probe_keys: [self.first_probe, *self.next_probe],
                edits,
                lines: self.lines,
                unprobed: std::mem::take(&mut self.unprobed),
                implied: self.implied,
                probed,
            },
            probes: self.probes,
        }
    }
}

/// The mutant gem's replacements of a whole expression by a literal.
const SINGLETON_KINDS: [&str; 3] = ["true", "false", "nil"];

/// What `BasicObject` defines itself: a stand-in receiver would answer
/// these instead of passing them on.
const BASIC_OBJECT_METHODS: [&str; 8] = [
    "equal?",
    "instance_eval",
    "instance_exec",
    "method_missing",
    "singleton_method_added",
    "singleton_method_removed",
    "singleton_method_undefined",
    "initialize",
];

/// Methods with an effect on their receiver (or a call of something
/// named), whose replacement could not be computed beside the original.
fn mutating_method(name: &str) -> bool {
    name.ends_with('!')
        || matches!(
            name,
            "append"
                | "prepend"
                | "push"
                | "pop"
                | "shift"
                | "unshift"
                | "send"
                | "__send__"
                | "public_send"
                | "method"
                | "public_method"
                | "sample"
                | "shuffle"
        )
}

/// A read of a variable or `self`, with nothing else in it: its truth can
/// be read without running anything.
fn variable_read(node: &Node<'_>) -> bool {
    if let Some(parentheses) = node.as_parentheses_node() {
        // `(x)` holds one statement; `()` none, `(x; y)` two.
        return parentheses
            .body()
            .and_then(|body| body.as_statements_node())
            .and_then(|statements| only(statements.body().iter()))
            .is_some_and(|inner| variable_read(&inner));
    }
    node.as_local_variable_read_node().is_some()
        || node.as_instance_variable_read_node().is_some()
        || node.as_global_variable_read_node().is_some()
        || node.as_self_node().is_some()
}

/// The one item, where there is exactly one.
fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    match (items.next(), items.next()) {
        (Some(first), None) => Some(first),
        _ => None,
    }
}

/// An expression whose evaluation does nothing but give its value: a
/// variable read or a literal without interpolation. A mutant that leaves
/// it out changes nothing else.
fn pure_value(node: &Node<'_>) -> bool {
    variable_read(node)
        || node.as_integer_node().is_some()
        || node.as_float_node().is_some()
        || node.as_rational_node().is_some()
        || node.as_nil_node().is_some()
        || node.as_true_node().is_some()
        || node.as_false_node().is_some()
        || node.as_symbol_node().is_some()
        || node.as_string_node().is_some()
}

/// The statement lists of a ternary's two arms.
fn arm_statements<'n>(node: &IfNode<'n>) -> Vec<StatementsNode<'n>> {
    let otherwise = node
        .subsequent()
        .and_then(|subsequent| subsequent.as_else_node())
        .and_then(|else_node| else_node.statements());
    node.statements().into_iter().chain(otherwise).collect()
}

/// The statements of a block's or a method's body, `begin`-less `rescue`
/// included: Prism makes such a body a statement list or a `begin`.
fn body_statements<'n>(body: Option<Node<'n>>) -> Option<StatementsNode<'n>> {
    let body = body?;
    match body.as_statements_node() {
        Some(statements) => Some(statements),
        None => body
            .as_begin_node()
            .expect("Prism makes a body a statement list or a `begin`")
            .statements(),
    }
}

/// The one statement parentheses hold, if they hold exactly one. Prism flags
/// parentheses holding more than one, so an unflagged body's first statement
/// is its only one. Only parentheses in a pattern (`in (1 | 2)`) hold
/// something other than statements.
fn sole_statement<'n>(parens: &ruby_prism::ParenthesesNode<'n>) -> Option<Node<'n>> {
    if parens.is_multiple_statements() {
        return None;
    }
    parens.body()?.as_statements_node()?.body().iter().next()
}

/// The operand of `!x` or `not x`: a `!` called with neither arguments nor a
/// block. Prism gives every `!` a receiver, `not()` its parentheses.
fn negated<'n>(node: &Node<'n>) -> Option<Node<'n>> {
    let call = node.as_call_node()?;
    let plain =
        call.name().as_slice() == b"!" && call.arguments().is_none() && call.block().is_none();
    plain.then(|| call.receiver())?
}

fn limitation(id: &str, file: &str, line: usize, source: &str, reason: &str) -> serde_json::Value {
    json!({
        "id": id,
        "kind": "semantic-safety",
        "file": file,
        "line": line,
        "column": 0,
        "source": source,
        "reason": reason
    })
}

impl<'pr> Visit<'pr> for Collector<'_> {
    fn visit_statements_node(&mut self, node: &StatementsNode<'pr>) {
        if !self
            .expression_lists
            .contains(&node.location().start_offset())
        {
            self.statements(node);
        }
        ruby_prism::visit_statements_node(self, node);
    }

    fn visit_parentheses_node(&mut self, node: &ruby_prism::ParenthesesNode<'pr>) {
        if let Some(body) = node.body() {
            self.expression_lists.insert(body.location().start_offset());
        }
        ruby_prism::visit_parentheses_node(self, node);
    }

    fn visit_embedded_statements_node(&mut self, node: &ruby_prism::EmbeddedStatementsNode<'pr>) {
        if let Some(statements) = node.statements() {
            self.expression_lists
                .insert(statements.location().start_offset());
        }
        ruby_prism::visit_embedded_statements_node(self, node);
    }

    fn visit_if_node(&mut self, node: &IfNode<'pr>) {
        let offset = node.location().start_offset();
        if self.guard_nodes.contains(&offset) {
            // A `case/in` guard: Prism hands the guarded pattern over as the
            // guard's statements, but a pattern is not a statement. Only the
            // predicate holds code.
            self.depth += 1;
            self.visit(&node.predicate());
            self.depth -= 1;
            return;
        }
        if self.elsif_nodes.contains(&offset) {
            self.depth += 1;
            ruby_prism::visit_if_node(self, node);
            self.depth -= 1;
            return;
        }
        if let Some(truthy) = self.literal_truth(node.predicate()) {
            // Ruby compiles only the live arm of `if false` / `if true` and
            // reports no branch for it; the dead arm is not code that can run.
            // A folded `x and false` still evaluates `x`, whose own code is
            // measured like any expression.
            self.depth += 1;
            self.visit(&node.predicate());
            // A ternary's arms are expressions here too: probed as statements,
            // `true ? :yes : :no` became `true ? hit; :yes : :no`, which Ruby
            // refuses, and the whole file lost its branches.
            if node.if_keyword_loc().is_none() {
                // A ternary has both its arms.
                arm_statements(node).into_iter().for_each(|statements| {
                    self.expression_lists
                        .insert(statements.location().start_offset());
                });
            }
            if truthy {
                if let Some(statements) = node.statements() {
                    self.visit_statements_node(&statements);
                }
            } else if let Some(subsequent) = node.subsequent() {
                match subsequent.as_if_node() {
                    Some(elsif) => self.visit_if_node(&elsif),
                    // Not an `elsif`, so an `else`.
                    None => {
                        if let Some(statements) = subsequent
                            .as_else_node()
                            .and_then(|else_node| else_node.statements())
                        {
                            self.visit_statements_node(&statements);
                        }
                    }
                }
            }
            self.depth -= 1;
            return;
        }
        // Ternaries have no `if` keyword; `elsif` is reached through
        // `subsequent` and handled by the parent's chain walk below.
        let kind = if node.if_keyword_loc().is_none() {
            "ternary"
        } else {
            "if"
        };
        self.if_node(node, kind);
        let mut subsequent = node.subsequent();
        while let Some(next) = subsequent {
            match next.as_if_node() {
                Some(elsif) => {
                    self.elsif_nodes.insert(elsif.location().start_offset());
                    self.if_node(&elsif, "elsif");
                    subsequent = elsif.subsequent();
                }
                None => break,
            }
        }
        self.depth += 1;
        // Children: predicate, statements, then the chain. Elsif nodes are
        // visited as children here too, but `if_node` deduplicates by
        // decision id.
        ruby_prism::visit_if_node(self, node);
        self.depth -= 1;
    }

    fn visit_unless_node(&mut self, node: &ruby_prism::UnlessNode<'pr>) {
        if self.guard_nodes.contains(&node.location().start_offset()) {
            self.depth += 1;
            self.visit(&node.predicate());
            self.depth -= 1;
            return;
        }
        if let Some(truthy) = self.literal_truth(node.predicate()) {
            self.depth += 1;
            self.visit(&node.predicate());
            if truthy {
                if let Some(else_node) = node.else_clause()
                    && let Some(statements) = else_node.statements()
                {
                    self.visit_statements_node(&statements);
                }
            } else if let Some(statements) = node.statements() {
                self.visit_statements_node(&statements);
            }
            self.depth -= 1;
            return;
        }
        self.unless_node(node);
        self.depth += 1;
        ruby_prism::visit_unless_node(self, node);
        self.depth -= 1;
    }

    fn visit_while_node(&mut self, node: &WhileNode<'pr>) {
        self.loop_node(
            &node.location(),
            node.predicate(),
            node.statements(),
            node.is_begin_modifier(),
            false,
        );
        self.depth += 1;
        ruby_prism::visit_while_node(self, node);
        self.depth -= 1;
    }

    fn visit_until_node(&mut self, node: &UntilNode<'pr>) {
        self.loop_node(
            &node.location(),
            node.predicate(),
            node.statements(),
            node.is_begin_modifier(),
            true,
        );
        self.depth += 1;
        ruby_prism::visit_until_node(self, node);
        self.depth -= 1;
    }

    fn visit_for_node(&mut self, node: &ForNode<'pr>) {
        self.for_node(node);
        self.depth += 1;
        ruby_prism::visit_for_node(self, node);
        self.depth -= 1;
    }

    fn visit_case_node(&mut self, node: &CaseNode<'pr>) {
        self.case_node(node);
        self.depth += 1;
        ruby_prism::visit_case_node(self, node);
        self.depth -= 1;
    }

    fn visit_case_match_node(&mut self, node: &CaseMatchNode<'pr>) {
        self.case_match_node(node);
        self.depth += 1;
        ruby_prism::visit_case_match_node(self, node);
        self.depth -= 1;
    }

    fn visit_and_node(&mut self, node: &AndNode<'pr>) {
        let location = node.location();
        if !self.tree_logicals.contains(&location.start_offset()) {
            let left = node.left();
            self.value_logical("and", &left, location.start_offset(), location.end_offset());
            self.value_decision(|| node.left());
        }
        self.depth += 1;
        ruby_prism::visit_and_node(self, node);
        self.depth -= 1;
    }

    fn visit_or_node(&mut self, node: &OrNode<'pr>) {
        let location = node.location();
        if !self.tree_logicals.contains(&location.start_offset()) {
            let left = node.left();
            self.value_logical("or", &left, location.start_offset(), location.end_offset());
            self.value_decision(|| node.left());
        }
        self.depth += 1;
        ruby_prism::visit_or_node(self, node);
        self.depth -= 1;
    }

    fn visit_call_node(&mut self, node: &CallNode<'pr>) {
        if node.name().as_slice() == b"!" && node.arguments().is_none() && node.block().is_none() {
            self.value_decision(|| node.as_node());
        }
        if node.name().as_slice() == b"new"
            && node.receiver().is_some_and(|receiver| {
                receiver
                    .as_constant_read_node()
                    .is_some_and(|constant| constant.name().as_slice() == b"Ractor")
            })
            && let Some(block) = node.block()
            && block.as_block_node().is_some()
        {
            let location = block.location();
            self.ractor_blocks
                .push((location.start_offset(), location.end_offset()));
        }
        if node.name().as_slice() == b"refine"
            && node.receiver().is_none()
            && let Some(block) = node.block()
            && block.as_block_node().is_some()
        {
            let location = block.location();
            self.refine_blocks
                .push([location.start_offset(), location.end_offset()]);
        }
        // `&.` always follows a receiver.
        if let Some(receiver) = node.is_safe_navigation().then(|| node.receiver()).flatten() {
            self.safe_navigation(node, &receiver);
        }
        if let Some(block) = node.block()
            && let Some(block) = block.as_block_node()
            && let Some(receiver) = node.receiver()
            && !node.is_safe_navigation()
            && ITERATORS.contains(&node.name().as_slice())
        {
            self.iterator_loop(node, &receiver, &block);
        }
        if self.values {
            self.operand_probe(node);
            self.call_probe(node);
        }
        self.depth += 1;
        ruby_prism::visit_call_node(self, node);
        self.depth -= 1;
    }

    fn visit_local_variable_or_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableOrWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            // `mod ||= x` declares `mod` where it stands: read up front, a
            // first `mod` is a method call and raises. Found on
            // addressable's `normalize_path`.
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_local_variable_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_local_variable_and_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableAndWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "and",
            location.start_offset(),
            location.end_offset(),
            // `mod ||= x` declares `mod` where it stands: read up front, a
            // first `mod` is a method call and raises. Found on
            // addressable's `normalize_path`.
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_local_variable_and_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_instance_variable_or_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableOrWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            Some(node.name().as_slice()),
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_instance_variable_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_instance_variable_and_write_node(
        &mut self,
        node: &ruby_prism::InstanceVariableAndWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "and",
            location.start_offset(),
            location.end_offset(),
            Some(node.name().as_slice()),
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_instance_variable_and_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_global_variable_or_write_node(
        &mut self,
        node: &ruby_prism::GlobalVariableOrWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            Some(node.name().as_slice()),
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_global_variable_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_class_variable_or_write_node(
        &mut self,
        node: &ruby_prism::ClassVariableOrWriteNode<'pr>,
    ) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            // Reading an uninitialized class variable raises (unlike an
            // instance or global variable), so it cannot be re-read up front;
            // the arrival form counts the skipped side instead. Found by the
            // corpus sweep on railties' `@@extensions ||= {}`.
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_class_variable_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_call_or_write_node(&mut self, node: &ruby_prism::CallOrWriteNode<'pr>) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_call_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_call_and_write_node(&mut self, node: &ruby_prism::CallAndWriteNode<'pr>) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "and",
            location.start_offset(),
            location.end_offset(),
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_call_and_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_index_or_write_node(&mut self, node: &ruby_prism::IndexOrWriteNode<'pr>) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_index_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_index_and_write_node(&mut self, node: &ruby_prism::IndexAndWriteNode<'pr>) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "and",
            location.start_offset(),
            location.end_offset(),
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_index_and_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_constant_or_write_node(&mut self, node: &ruby_prism::ConstantOrWriteNode<'pr>) {
        let location = node.location();
        let value = node.value();
        self.op_assign(
            "or",
            location.start_offset(),
            location.end_offset(),
            None,
            &value,
        );
        self.depth += 1;
        ruby_prism::visit_constant_or_write_node(self, node);
        self.depth -= 1;
    }

    fn visit_def_node(&mut self, node: &DefNode<'pr>) {
        self.def_node(node);
        self.depth += 1;
        ruby_prism::visit_def_node(self, node);
        self.depth -= 1;
    }

    fn visit_begin_node(&mut self, node: &BeginNode<'pr>) {
        // Explicit `begin ... end`. Method and block bodies reach `begin_node`
        // through their hosts, which know the closing keyword; the branch id
        // dedupes the second visit.
        if node.begin_keyword_loc().is_some() {
            self.begin_node(node);
        }
        self.depth += 1;
        ruby_prism::visit_begin_node(self, node);
        self.depth -= 1;
    }

    fn visit_block_node(&mut self, node: &ruby_prism::BlockNode<'pr>) {
        if let Some(body) = node.body()
            && let Some(begin) = body.as_begin_node()
        {
            self.begin_node(&begin);
        }
        self.depth += 1;
        ruby_prism::visit_block_node(self, node);
        self.depth -= 1;
    }

    fn visit_lambda_node(&mut self, node: &ruby_prism::LambdaNode<'pr>) {
        if let Some(body) = node.body()
            && let Some(begin) = body.as_begin_node()
        {
            self.begin_node(&begin);
        }
        self.depth += 1;
        ruby_prism::visit_lambda_node(self, node);
        self.depth -= 1;
    }

    fn visit_rescue_modifier_node(&mut self, node: &RescueModifierNode<'pr>) {
        self.rescue_modifier(node);
        self.depth += 1;
        ruby_prism::visit_rescue_modifier_node(self, node);
        self.depth -= 1;
    }
}

/// Build the complete obligation manifest and probe plan for one Ruby file.
/// `next_probe` numbers probes uniquely across the whole project.
pub fn build_ruby_obligations(
    file: &str,
    source: &[u8],
    next_probe: &mut u64,
) -> Result<RubyFileObligations, RubyInstrumenterError> {
    build_ruby_obligations_with(file, source, next_probe, false)
}

/// [`build_ruby_obligations`], with infection probes on binary operators
/// where `values` asks for them (`docs/design/ruby-mutation.md`).
pub fn build_ruby_obligations_with(
    file: &str,
    source: &[u8],
    next_probe: &mut u64,
    values: bool,
) -> Result<RubyFileObligations, RubyInstrumenterError> {
    let result = ruby_prism::parse(source);
    let errors = result
        .errors()
        .map(|error| error.message().to_owned())
        .collect::<Vec<_>>();
    if !errors.is_empty() {
        return Err(RubyInstrumenterError::Parse(errors.join("; ")));
    }
    let mut collector = Collector::new(file, source, next_probe);
    collector.values = values;
    collector.branches_measured = values || crate::metric_selection::selected().branches;
    collector.visit(&result.node());
    Ok(collector.finish())
}

/// Apply a plan's edits to the original source the way the runtime does.
pub fn apply_edits(source: &[u8], edits: &[Edit]) -> Vec<u8> {
    let mut output =
        Vec::with_capacity(source.len() + edits.iter().map(|e| e.text.len()).sum::<usize>());
    let mut cursor = 0;
    for edit in edits {
        output.extend_from_slice(&source[cursor..edit.offset]);
        output.extend_from_slice(edit.text.as_bytes());
        cursor = edit.offset;
    }
    output.extend_from_slice(&source[cursor..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An infection probe wraps a binary operator's receiver alone, inside
    /// any wrapper of the comparison that opens where the receiver does, and
    /// leaves out the operators that set `$~`.
    #[test]
    fn operand_probes_wrap_the_receiver_inside_a_condition() {
        let source = b"def existing?(key)\n  !@overwrite && key != \"MODE\" && ENV.key?(key)\nend\ndef m(a, b)\n  a =~ b\n  a + b * 2\nend\n";
        let mut next = 0;
        let obligations = build_ruby_obligations_with("a.rb", source, &mut next, true).unwrap();
        let text = String::from_utf8(apply_edits(source, &obligations.plan.edits)).unwrap();
        assert!(
            ruby_prism::parse(text.as_bytes()).errors().next().is_none(),
            "{text}"
        );
        assert!(
            text.contains("bo(") && text.contains(", (key)) != \"MODE\""),
            "{text}"
        );
        assert!(
            !text.contains("=~ b") || !text.contains("bo(") || text.matches("bo(").count() == 3,
            "{text}"
        );
        assert_eq!(
            obligations.value_sites.keys().cloned().collect::<Vec<_>>(),
            [
                "a.rb:2:18-2:31",
                "a.rb:2:35-2:48",
                "a.rb:6:3-6:12",
                "a.rb:6:7-6:12"
            ]
        );
    }

    /// Value probes on predicates that read a variable and on calls the
    /// mutant gem replaces: each records only the kinds whose replacement
    /// leaves out nothing but values; a call with an effect, a `self`
    /// receiver or a block is not probed.
    #[test]
    fn truth_and_call_probes_record_the_kinds_they_can_compute() {
        let source = b"def m(a, s, b)\n  return 1 if a\n  t = s.empty? ? 2 : 3\n  s.strip\n  s.upcase!\n  self.size?\n  s.start_with?(b.to_s)\n  s.map { 1 }\n  a + b.size\nend\n";
        let mut next = 0;
        let obligations = build_ruby_obligations_with("a.rb", source, &mut next, true).unwrap();
        let text = String::from_utf8(apply_edits(source, &obligations.plan.edits)).unwrap();
        assert!(
            ruby_prism::parse(text.as_bytes()).errors().next().is_none(),
            "{text}"
        );
        let sites: Vec<String> = obligations
            .value_sites
            .iter()
            .map(|(site, kinds)| {
                format!(
                    "{site} {}",
                    kinds.iter().cloned().collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        assert_eq!(
            sites,
            [
                "a.rb:2:15-2:16 false,true",
                "a.rb:3:7-3:15 any?,false,nil,receiver,true",
                "a.rb:4:3-4:10 lstrip,nil,receiver,rstrip",
                "a.rb:7:17-7:23 nil,receiver,to_str",
                "a.rb:7:3-7:24 end_with?",
                "a.rb:9:3-9:13 -,right"
            ],
            "{text}"
        );
        assert!(text.contains("cv(") && text.contains("mc("), "{text}");
    }

    /// Calls a probe could not make beside the original, or whose
    /// replacement could have an effect, are left alone; a predicate's
    /// probes compare by truth; a file with a refinement has no call probes.
    #[test]
    fn value_probes_leave_out_what_they_cannot_compute() {
        let source = b"def m(a, s, b, *r)\n  a.push(1)\n  s.equal?(b)\n  s&.strip\n  s.start_with?(a, b, s)\n  s.start_with?(*r)\n  s.start_with?(x: 1)\n  s.map(&b)\n  self + 1\n  a.+(b)\n  Ractor.new { s.strip }\n  return 1 if (a)\n  return 2 unless @i\n  return 3 if $g\n  return 4 if (a; b)\n  return 5 if a.b\n  s.strip while a < b\nend\ndef f(...) = g.start_with?(...)\n";
        let mut next = 0;
        let obligations = build_ruby_obligations_with("a.rb", source, &mut next, true).unwrap();
        let text = String::from_utf8(apply_edits(source, &obligations.plan.edits)).unwrap();
        assert!(
            ruby_prism::parse(text.as_bytes()).errors().next().is_none(),
            "{text}"
        );
        let sites: Vec<String> = obligations
            .value_sites
            .iter()
            .map(|(site, kinds)| {
                format!(
                    "{site} {}",
                    kinds.iter().cloned().collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        assert_eq!(
            sites,
            [
                "a.rb:12:15-12:18 false,true",
                "a.rb:13:19-13:21 false,true",
                "a.rb:14:15-14:17 false,true",
                "a.rb:17:17-17:22 ==,eql?,equal?,false,left,nil,right,true",
                "a.rb:17:3-17:10 lstrip,nil,receiver,rstrip"
            ],
            "{text}"
        );
        let conditions: Vec<bool> = obligations
            .probes
            .values()
            .filter_map(|target| match target {
                ProbeTarget::Operand { condition, .. } | ProbeTarget::Call { condition, .. } => {
                    Some(*condition)
                }
                _ => None,
            })
            .collect();
        assert_eq!(conditions, [true, false], "{text}");

        assert!(
            obligations
                .probes
                .values()
                .filter(|target| matches!(
                    target,
                    ProbeTarget::Operand { .. }
                        | ProbeTarget::Call { .. }
                        | ProbeTarget::Truth { .. }
                ))
                .all(|target| target_ids(target).is_empty())
        );

        let refined = b"using Refinements\ndef m(s)\n  s.strip\nend\n";
        let mut next = 0;
        let obligations = build_ruby_obligations_with("b.rb", refined, &mut next, true).unwrap();
        assert!(obligations.value_sites.is_empty());
    }

    /// What a mutant leaves out decides whether it is linked: each literal
    /// and read counts as a value alone, a call does not; a Ractor's block
    /// and an empty or two-statement parenthesis get no probe.
    #[test]
    fn value_probes_link_a_mutant_only_where_what_it_leaves_out_is_a_value() {
        let source = b"def m(a, s)\n  a.size + a\n  a + 1.5\n  a + 2r\n  a == nil\n  a == true\n  a == false\n  s.end_with?(:x)\n  s.start_with?(\"x\")\n  s._hidden?\n  return 1 if self\n  return 2 if ()\n  return 3 if (a; s)\n  Ractor.new { a + 1 if a }\nend\n";
        let mut next = 0;
        let obligations = build_ruby_obligations_with("a.rb", source, &mut next, true).unwrap();
        let text = String::from_utf8(apply_edits(source, &obligations.plan.edits)).unwrap();
        assert!(
            ruby_prism::parse(text.as_bytes()).errors().next().is_none(),
            "{text}"
        );
        let kinds = |site: &str| {
            obligations
                .value_sites
                .get(site)
                .map(|kinds| kinds.iter().cloned().collect::<Vec<_>>().join(","))
                .unwrap_or_default()
        };
        // The left operand is a call: only what keeps it is linked.
        assert_eq!(kinds("a.rb:2:3-2:13"), "-,left", "{text}");
        for (site, kinds_wanted) in [
            ("a.rb:3:3-3:10", "-,false,left,nil,right,true"),
            ("a.rb:4:3-4:9", "-,false,left,nil,right,true"),
            ("a.rb:5:3-5:11", "false,left,nil,right,true"),
            ("a.rb:6:3-6:12", "false,left,nil,right,true"),
            ("a.rb:7:3-7:13", "false,left,nil,right,true"),
            ("a.rb:8:3-8:18", "false,nil,receiver,start_with?,true"),
            ("a.rb:9:3-9:21", "end_with?,false,nil,receiver,true"),
            ("a.rb:10:3-10:13", "false,nil,receiver,true"),
            ("a.rb:11:15-11:19", "false,true"),
        ] {
            assert_eq!(kinds(site), kinds_wanted, "{site}: {text}");
        }
        assert!(
            !text.contains("cv(0, (())") && text.matches("cv(").count() == 1,
            "{text}"
        );
        assert!(!text.contains("Ractor.new { $__supercov"), "{text}");
    }

    /// Shapes probes go around -- jumps out of `unless`/`else` and
    /// `begin`/`rescue`/`else`, empty bodies, negations, `case` without a
    /// body, loops -- each still parses once probed, with its decisions.
    #[test]
    fn every_shape_still_parses_once_probed() {
        let shapes = [
            "def a(x)\n  unless x\n    return 1\n  else\n    return 2\n  end\nend\n",
            "def b(x)\n  unless x\n  else\n    1\n  end\nend\n",
            "def c(x)\n  begin\n    raise 'no' if x\n  rescue StandardError\n    return 1\n  else\n    return 2\n  ensure\n    x\n  end\nend\n",
            "def d(x, y)\n  return 1 if !x && !!y\n  z = !(x || y)\n  (x; y) ? 1 : 2\n  (x) && (y)\n  z\nend\n",
            "def e(x)\n  if x\n  elsif !x\n  else\n  end\n  while x\n  end\n  until x\n  end\nend\n",
            "def f(x)\n  case x\n  when 1\n  when 2 then :two\n  else\n  end\n  case\n  when x then 1\n  end\nend\n",
            "def g(xs)\n  for x in xs\n    next if x\n    break unless x\n  end\n  loop do\n    break\n  end\n  begin\n    xs.pop\n  end while xs.any?\nend\n",
            "def h(x)\n  x ||= 1\n  x &&= 2\n  y = x or 3\n  w = (x and y)\n  puts(x) unless w\n  foo.bar&.baz\n  x.then { |v| v ? 1 : 2 }\nend\n",
            "def i(x) = x ? 1 : 2\n",
            "def j(x)\n  x rescue nil\n  y = x.nil? ? (raise 'n') : x\n  y\nend\n",
            // Jumps inside a value: an arm returns, so the value is probed by arm.
            "def k(x)\n  y = unless x then 1 else return 2 end\n  z = unless x then return 3 end\n  w = (begin; return 4 if x; 5; rescue StandardError; return 6; else; 7; end)\n  v = (begin; x; rescue ArgumentError; 8; rescue StandardError; return 9; end)\n  u = case x when 1 then return 10 else 11 end\n  [y, z, w, v, u]\nend\n",
            "def l(x)\n  y = if x then 1 elsif x.nil? then return 2 else 3 end\n  z = (begin; 1; rescue; 2; end)\n  [y, z]\nend\n",
            // Parentheses and negations around a decision's conditions.
            "def m(a, b)\n  return 1 if ()\n  return 2 if (a; b)\n  return 3 if !(a && b)\n  return 4 if not(a || b)\n  return 5 if !!a\n  return 6 if (!a) && ((b))\n  7\nend\n",
            // Values whose arms may or may not jump, in every construct.
            "def n(x)\n  a = (unless x then 1 end)\n  b = (begin; return 1 if x; 2; end)\n  c = (begin; 1; rescue; 2; else; return 3 if x; 4; end)\n  d = (begin; 1; rescue ArgumentError; 2; rescue StandardError; 3; end)\n  e = case x when 1 then 2 end\n  f = case x\n      in Integer then (return 3 if x; 3)\n      else 4\n      end\n  g = case x\n      in Integer then 5\n      end\n  h = (x; return 6 if x; 7)\n  i = ()\n  [a, b, c, d, e, f, g, h, i]\nend\n",
            // The last statement of a `begin ... rescue` body is where its
            // completion is probed: every shape it can take.
            "def r1(x)\n  begin\n    a, b = x, 2\n  rescue StandardError\n    nil\n  end\nend\ndef r2\n  begin\n    alias r3 r2\n  rescue StandardError\n    nil\n  end\nend\ndef r4\n  begin\n    undef r4\n  rescue StandardError\n    nil\n  end\nend\n",
            "def r5(x)\n  begin\n    if x\n      return 1\n    elsif x.nil?\n      return 2\n    else\n      3\n    end\n  rescue StandardError\n    nil\n  end\nend\ndef r6(x)\n  begin\n    unless x\n      1\n    end\n  rescue StandardError\n    nil\n  end\nend\ndef r7(x)\n  begin\n    unless x\n      return 1\n    else\n      2\n    end\n  rescue StandardError\n    nil\n  end\nend\n",
            "def r8(x)\n  begin\n    begin\n      return 1 if x\n      2\n    rescue ArgumentError\n      return 3\n    rescue StandardError\n      4\n    end\n  rescue StandardError\n    nil\n  end\nend\ndef r9(x)\n  begin\n    begin\n      x\n    rescue ArgumentError\n      5\n    else\n      return 6\n    end\n  rescue StandardError\n    nil\n  end\nend\n",
            "def r10(x)\n  begin\n    case x\n    when 1 then return 1\n    when 2 then 2\n    else 3\n    end\n  rescue StandardError\n    nil\n  end\nend\ndef r11(x)\n  begin\n    case x\n    in Integer then return 1\n    else 2\n    end\n  rescue StandardError\n    nil\n  end\nend\ndef r12(x)\n  begin\n    (x; return 1)\n  rescue StandardError\n    nil\n  end\nend\ndef r13(x)\n  begin\n    ()\n  rescue StandardError\n    nil\n  end\nend\n",
            "def r14(xs)\n  xs.each do |x|\n    begin\n      redo if x.nil?\n      next x\n    rescue StandardError\n      nil\n    end\n  end\nend\ndef r15(x)\n  begin\n    x.call\n  rescue StandardError\n    begin\n      retry\n    rescue StandardError\n      nil\n    end\n  end\nend\ndef r16(xs)\n  xs.each do |x|\n    begin\n      break x, 1\n    rescue StandardError\n      nil\n    end\n  end\nend\n",
            // Last statements that cannot be wrapped or that jump.
            "def o\n  a, b = 1, 2\nend\ndef p\n  alias q o\nend\ndef r\n  alias $new $old\nend\ndef s\n  undef r\nend\n",
            "def t(x)\n  begin\n    x.call\n  rescue StandardError\n    retry\n  end\nend\ndef u(xs)\n  xs.each { |x| redo if x }\n  xs.each do |x|\n    next x if x\n    break\n  end\nend\n",
            "def v(x)\n  if x\n    return 1\n  elsif x.nil?\n    2\n  end\nend\ndef w(x)\n  unless x\n    1\n  end\nend\ndef y(x)\n  case x\n  in 1 then return 1\n  in 2 then 2\n  end\nend\n",
            "def z(x)\n  return 1 if !x.nil?\n  return 2 if x.!\n  return 3 if !x.call(1)\n  return 4 if x&.y && !x\n  x&.(1)\n  (x)\nend\n",
            // Empty bodies: a loop's, a `begin`'s before its rescue, a rescue's
            // and an `in` arm's, each where a value is and where it is not.
            "def e1(xs)\n  for x in xs\n  end\n  for y in xs do end\nend\n",
            "def e2\n  begin\n  rescue StandardError\n    1\n  end\nend\ndef e3\n  begin\n    1\n  rescue StandardError\n  end\nend\n",
            "def e4(x)\n  case x\n  in Integer\n  in String then 1\n  end\nend\n",
            "def e5(x)\n  a = case x\n      when 1\n      else return 1\n      end\n  b = unless x then else return 2 end\n  c = (begin; rescue; return 3; end)\n  d = case x\n      in Integer\n      else return 4\n      end\n  [a, b, c, d]\nend\n",
            "def e6(x)\n  y = if x then else return 1 end\n  z = if x then return 2 elsif x.nil? then else 3 end\n  [y, z]\nend\n",
            "def e7(xs)\n  xs&.map { |x| x ? 1 : 2 }\n  xs&.each do |x|\n    next unless x\n  end\nend\n",
            // Predicates Ruby folds, and parentheses that hold nothing, two
            // statements or parentheses.
            "def f1(x, y)\n  return 1 if 1 and 2\n  return 2 if false or nil\n  return 3 if ()\n  return 4 if (x; y)\n  return 5 if ((x))\n  6\nend\n",
            // Nothing at all, an empty body, a `begin` with an `ensure` and
            // no rescue, values whose `case` has no `else`, a longer `elsif`
            // chain, and jumps that carry no value.
            "",
            "def g1; end\n",
            "def g2(x)\n  y = begin\n    x\n  ensure\n    x\n  end\n  y\nend\ndef g3(x)\n  begin\n    x\n  ensure\n    x\n  end\nend\n",
            "def g4(x)\n  v = case x\n      when 1 then return 1\n      end\n  w = case x\n      in 1 then return 2\n      end\n  [v, w]\nend\n",
            "def g5(x)\n  if x\n    1\n  elsif x.nil?\n    2\n  elsif x == 0\n    3\n  end\nend\n",
            "def g7(x)\n  if false\n    1\n  elsif x\n    2\n  end\nend\n",
            "def g6(xs)\n  xs.each { |x| break }\n  xs.each { |x| next }\n  xs.each do |x|\n    begin\n      next\n    rescue StandardError\n      nil\n    ensure\n      x\n    end\n  end\nend\n",
        ];
        for source in shapes {
            let mut next = 0;
            let obligations = build_ruby_obligations("lib/l.rb", source.as_bytes(), &mut next)
                .unwrap_or_else(|error| panic!("{error:?}\n{source}"));
            assert_no_edit_breaks_a_line(&obligations.plan.edits);
            let probed = apply_edits(source.as_bytes(), &obligations.plan.edits);
            let parsed = ruby_prism::parse(&probed);
            let errors = parsed
                .errors()
                .map(|error| error.message().to_owned())
                .collect::<Vec<_>>();
            assert!(
                errors.is_empty(),
                "{errors:?}\n{source}\n{}",
                String::from_utf8_lossy(&probed)
            );
        }
        let mut next = 0;
        assert!(matches!(
            build_ruby_obligations("lib/l.rb", b"def broken(\n", &mut next),
            Err(RubyInstrumenterError::Parse(_))
        ));
    }

    /// Every probe target a file's shapes make names its ids, so a dropped
    /// probe's implications are found by any of them; a plan reads back as
    /// it was written; an empty plan moves to the Ractor-safe receiver too.
    #[test]
    fn each_probe_target_names_its_ids_and_a_plan_round_trips() {
        let source = "def a(xs, x, y)\n  for v in xs\n    v\n  end\n  z = x || y\n  w ||= x\n  x&.call\n  begin\n    x.call\n  rescue ArgumentError\n    1\n  rescue StandardError\n    2\n  end\n  while x && y\n    break\n  end\n  if x then end\n  [z, w]\nend\n";
        let mut next = 0;
        let obligations = build_ruby_obligations("lib/a.rb", source.as_bytes(), &mut next).unwrap();
        let mut kinds = std::collections::HashSet::new();
        for target in obligations.probes.values() {
            let ids = target_ids(target);
            assert!(
                !ids.is_empty() || matches!(target, ProbeTarget::Hits { .. }),
                "{target:?}"
            );
            kinds.insert(std::mem::discriminant(target));
        }
        assert!(kinds.len() >= 5, "{kinds:?}");
        assert!(target_ids(&ProbeTarget::Hits { ids: Vec::new() }).is_empty());
        // A value a mutant would give is no obligation.
        let truth = ProbeTarget::Truth {
            site: "s".into(),
            kinds: Vec::new(),
        };
        assert!(probe_obligations_of(&[(0, truth)].into()).is_empty());
        let plan = serde_json::to_value(&obligations.plan).unwrap();
        let read: RubyFilePlan = serde_json::from_value(plan.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), plan);
        let mut empty = RubyProbePlan {
            version: 1,
            root: String::new(),
            receiver: RUBY_PROBE_RECEIVER.into(),
            files: BTreeMap::new(),
            probes: BTreeMap::new(),
            ractors: false,
        };
        empty.files.insert("lib/a.rb".into(), read);
        empty.use_ractor_safe_receiver();
        let edits = &empty.files["lib/a.rb"].edits;
        assert!(
            edits
                .iter()
                .any(|edit| edit.text.contains(RUBY_RACTOR_SAFE_RECEIVER))
        );
        assert!(!edits.iter().any(|edit| edit.text.contains("$__supercov")));
        assert!(empty.ractors);
        assert_eq!(empty.receiver, RUBY_RACTOR_SAFE_RECEIVER);
    }

    /// Every line keeps its number once probed.
    fn assert_no_edit_breaks_a_line(edits: &[Edit]) {
        for edit in edits {
            assert!(!edit.text.contains('\n'), "{edit:?}");
        }
    }

    #[test]
    fn a_ternary_on_a_literal_still_parses_once_probed() {
        // Ruby compiles only the live arm of `true ? a : b`; that arm alone is
        // probed. Probed as a statement, the arm left `true ? hit; :yes : :no`,
        // which Ruby refuses, and the whole file lost its branches.
        for condition in ["true", "1", "1.0", "'s'", ":s", "false", "nil", "(true)"] {
            let source = format!("def go\n  x = {condition} ? :yes : :no\n  x\nend\n");
            let mut next = 0;
            let obligations =
                build_ruby_obligations("lib/l.rb", source.as_bytes(), &mut next).unwrap();
            let probed = apply_edits(source.as_bytes(), &obligations.plan.edits);
            let parsed = ruby_prism::parse(&probed);
            let errors = parsed
                .errors()
                .map(|error| error.message().to_owned())
                .collect::<Vec<_>>();
            assert!(
                errors.is_empty(),
                "{condition}: {errors:?}\n{}",
                String::from_utf8_lossy(&probed)
            );
        }
    }

    const SOURCE: &str = r#"class Shapes
  def classify(a, b, c)
    if a && (b || c)
      :yes
    elsif a
      :half
    else
      :no
    end
  end

  def loops(items, flag)
    total = 0
    items.each { |i| total += i if i > 2 && flag }
    while total > 100
      total -= 50
    end
    for x in items do total += x end
    total
  end

  def logical(a, b)
    x = a || b
    @cache ||= {}
    @cache[a] ||= b
    y = a ? 1 : 2; z = a&.size
    [x, y, z]
  end

  def guarded(s)
    Integer(s)
  rescue ArgumentError
    -1
  ensure
    @done = true
  end

  def cases(v)
    case v
    when 0 then :zero
    else :other
    end
    v.to_s rescue "bad"
  end
end
"#;

    #[test]
    fn discovers_obligations_with_stable_ids_and_newline_free_edits() {
        let mut probe = 0;
        let first = build_ruby_obligations("lib/shapes.rb", SOURCE.as_bytes(), &mut probe).unwrap();
        let mut probe = 0;
        let second =
            build_ruby_obligations("lib/shapes.rb", SOURCE.as_bytes(), &mut probe).unwrap();
        assert_eq!(first, second);
        let manifest = &first.manifest;
        let functions = manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Function)
            .map(|point| point.label.clone().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            functions,
            ["classify", "loops", "logical", "guarded", "cases"]
        );
        let compound = manifest
            .decisions
            .iter()
            .find(|decision| decision.source == "a && (b || c)")
            .unwrap();
        assert_eq!(compound.conditions, ["a", "b", "c"]);
        assert_eq!(compound.kind, "if");
        assert!(
            manifest
                .decisions
                .iter()
                .any(|d| d.kind == "elsif" && d.conditions == ["a"])
        );
        assert!(manifest.decisions.iter().any(|d| d.kind == "ternary"));
        assert!(manifest.decisions.iter().any(|d| d.kind == "while"));
        for kind in [
            "for",
            "logical-or",
            "or-assign",
            "safe-navigation",
            "begin",
            "rescue-0",
            "case-when-0",
            "case-else",
            "rescue-modifier",
        ] {
            assert!(
                manifest.branches.iter().any(|branch| branch.kind == kind),
                "missing branch kind {kind}"
            );
        }
        for edit in &first.plan.edits {
            assert!(!edit.text.contains('\n'));
        }
        assert!(
            first
                .plan
                .edits
                .windows(2)
                .all(|pair| pair[0].offset <= pair[1].offset)
        );
        // `@cache[a] ||= b` is measured through arrival and right-side
        // probes; nothing is unmeasured.
        assert!(manifest.unmeasured.is_empty());
        assert!(manifest.limitations.is_empty());
    }

    #[test]
    fn transformed_source_keeps_line_count_and_carries_probes() {
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/shapes.rb", SOURCE.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(SOURCE.as_bytes(), &obligations.plan.edits)).unwrap();
        assert_eq!(transformed.lines().count(), SOURCE.lines().count());
        assert!(
            shown(&transformed).contains(
                "if ((a) || !(HIT[8])) && (((b) && (HIT[9])) || ((c) ? (HIT[11]) : !(HIT[10])))"
            ),
            "{transformed}"
        );
        assert!(transformed.contains("$__supercov.z("), "{transformed}");
        assert!(transformed.contains("for x in $__supercov.f("));
        assert!(transformed.contains("do $__supercov_loop["));
        assert!(transformed.contains("x = $__supercov.l("));
        assert!(transformed.contains("($__supercov.pre("));
        assert!(transformed.contains("||= ($__supercov.es("));
        assert!(transformed.contains("rescue Exception => __supercov_e; $__supercov.p("));
        assert!(transformed.contains("$__supercov.h("));
        assert!(transformed.contains("$__supercov.ok("));
        assert!(transformed.contains("rescue $__supercov.hm("));
        // The second statement on the `y = ...; z = ...` line gets a probe.
        let shared = SOURCE.lines().position(|line| line.contains("; z = "));
        let line = transformed.lines().nth(shared.unwrap()).unwrap();
        assert!(shown(line).contains("; HIT["), "{line}");
    }

    #[test]
    fn jumps_and_endless_bodies_take_wrapped_probes_and_literal_predicates_fold() {
        let source = "def inc(x) = x + 1\n\
                      [1].each { |v| y = Integer(v) rescue next }\n\
                      if false\n  dead\nelse\n  live\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/x.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        assert!(
            shown(&transformed).contains("def inc(x) = (HIT[3]; x + 1)"),
            "{transformed}"
        );
        assert!(
            transformed.contains("rescue ($__supercov.hm0("),
            "{transformed}"
        );
        // `if false` has no branch and its dead arm no statements.
        assert!(obligations.manifest.decisions.is_empty());
        assert!(
            obligations
                .manifest
                .points
                .iter()
                .all(|point| point.source != "dead")
        );
        assert!(
            obligations
                .manifest
                .points
                .iter()
                .any(|point| point.source == "live")
        );
    }

    #[test]
    fn void_valued_last_statements_are_probed_arm_by_arm() {
        // Wrapping `if ... return ... else return ... end` in a value context
        // is a syntax error; each arm carries the completion probe instead.
        let source =
            "def m(c)\n  if c\n    return 1\n  else\n    return 2\n  end\nrescue\n  nil\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/v.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        assert_eq!(
            transformed.matches("$__supercov.ok(").count(),
            2,
            "{transformed}"
        );
        assert!(
            transformed.contains("return $__supercov.ok("),
            "{transformed}"
        );
        assert!(
            !obligations
                .manifest
                .unmeasured
                .iter()
                .any(|id| id.ends_with(":success")),
            "{:?}",
            obligations.manifest.unmeasured
        );
    }

    /// A body whose last statement can jump completes through one of that
    /// statement's arms. Each arm must have a probe, including any implicit
    /// fall-through, or the body's completion is declared unmeasured.
    #[test]
    fn a_body_ending_in_a_jump_is_observed_through_every_arm_or_declared() {
        for (last, observed) in [
            ("if c\n return 1\nelsif d\n return 2\nelse\n 3\nend", true),
            ("if c\n return 1\nend", true),
            ("return 1 if c", true),
            ("return if c", false),
            ("if c\nelse\n return 1\nend", false),
            ("if c\n return 1\nelse\nend", false),
            ("if c\n return 1\nelsif d\n return 2\nend", false),
            ("unless c\n return 1\nelse\n 2\nend", true),
            ("unless c\n return 1\nend", true),
            ("return 1 unless c", true),
            ("return unless c", false),
            ("unless c\nelse\n return 1\nend", false),
            ("unless c\n return 1\nelse\nend", false),
            (
                "case c\nwhen 1 then return 1\nwhen 2 then 2\nelse 3\nend",
                true,
            ),
            ("case c\nwhen 1 then return 1\nend", false),
            ("case c\nwhen 1\nelse\n return 2\nend", false),
            ("case c\nin 1 then return 1\nin 2 then 2\nelse 3\nend", true),
            ("case c\nin 1 then return 1\nend", false),
            ("case c\nin 1\nelse\n return 2\nend", false),
            (
                "begin\n 1\nrescue A\n return 2\nrescue B\n 3\nelse\n return 4\nend",
                true,
            ),
            ("begin\n return 1\nrescue\n 2\nend", true),
            ("begin\n 1\nrescue\n return 2\nelse\nend", false),
            ("begin\nrescue\n return 2\nend", false),
            ("begin\n return 1\nrescue\nend", false),
            ("(return 1)", true),
            ("case c\nwhen 1 then return 1\nelse\nend", false),
            ("case c\nin 1 then return 1\nelse\nend", false),
            ("begin\n return 1\nensure\n 2\nend", true),
            ("begin\n 1\nensure\n 2\nend", true),
        ] {
            let source = format!("def m(c, d)\n  begin\n{last}\n  rescue\n    nil\n  end\nend\n");
            let (obligations, _) = probed(&source);
            let declared = obligations
                .manifest
                .unmeasured
                .iter()
                .any(|id| id.ends_with(":success"));
            assert_eq!(!declared, observed, "{last}");
        }
    }

    #[test]
    fn expressions_that_can_return_are_never_wrapped() {
        // `ok(k, (if a then return b end))` passes an expression that can jump
        // as an argument, which makes Ruby's compiler miscount its stack.
        let source = "def m(a, d)\n  begin\n    if a\n      return d\n    end\n  ensure\n    unlock\n  end\n  d\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/e.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        assert!(
            !transformed.contains("$__supercov.ok(2, (if"),
            "{transformed}"
        );
        assert!(
            transformed.contains("return $__supercov.ok("),
            "{transformed}"
        );
        assert!(
            transformed.contains("end; $__supercov.ok("),
            "{transformed}"
        );
        assert!(obligations.manifest.unmeasured.is_empty());
        // With both arms present the arms carry the probe and nothing is lost.
        let both = "def m(a, d)\n  begin\n    if a\n      return d\n    else\n      d + 1\n    end\n  ensure\n    unlock\n  end\nend\n";
        let mut probe = 0;
        let obligations = build_ruby_obligations("lib/f.rb", both.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(both.as_bytes(), &obligations.plan.edits)).unwrap();
        assert!(
            transformed.contains("return $__supercov.ok("),
            "{transformed}"
        );
        assert!(
            !obligations
                .manifest
                .unmeasured
                .iter()
                .any(|id| id.ends_with(":success")),
            "{:?}",
            obligations.manifest.unmeasured
        );
    }

    /// A method whose parameters have no parentheses gets its entry probe
    /// after them, and the result is still Ruby.
    #[test]
    fn a_method_without_parentheses_is_entered_after_its_parameters() {
        let source = "def f a, b\nend\n";
        let mut probe = 0;
        let obligations = build_ruby_obligations("m.rb", source.as_bytes(), &mut probe).unwrap();
        let instrumented =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        assert!(
            instrumented.contains("def f a, b; $__supercov.hs(1)"),
            "{instrumented}"
        );
    }

    #[test]
    fn line_events_prove_bodies_and_probes_prove_the_rest() {
        // A body's first statement implies the branch, the method and the
        // decision outcome; an `if` without `else`, a `&.` and a `case`
        // without `else` are probed.
        let source = "def both(a)\n  if a\n    1\n  else\n    2\n  end\nend\n\ndef guard(a)\n  return 0 if a\n  a&.size\nend\n\ndef pick(v)\n  case v\n  when 1 then :one\n  when 2\n    :two\n  end\nend\n\ndef short = 3\n\ndef empty; end\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/m.rb", source.as_bytes(), &mut probe).unwrap();
        let plan = &obligations.plan;
        let manifest = &obligations.manifest;
        let function = |name: &str| {
            manifest
                .points
                .iter()
                .find(|point| {
                    point.kind == PointKind::Function && point.label.as_deref() == Some(name)
                })
                .unwrap()
                .id
                .clone()
        };
        let statement_on = |line: usize| plan.lines.get(&line).cloned().unwrap();
        let transformed = String::from_utf8(apply_edits(source.as_bytes(), &plan.edits)).unwrap();
        assert_eq!(transformed.lines().count(), source.lines().count());

        // `if a ... else ... end`: line 3 proves `both` and the true outcome,
        // line 5 the false outcome; no predicate probe.
        assert_eq!(
            plan.implied[&statement_on(2)].hits,
            [function("both")],
            "the `if` statement opens the method"
        );
        let three = &plan.implied[&statement_on(3)];
        assert!(three.hits.is_empty());
        assert_eq!(three.decisions.len(), 1);
        assert!(three.decisions[0].value);
        let five = &plan.implied[&statement_on(5)];
        assert!(!five.decisions[0].value);
        assert!(transformed.contains("if a\n"), "{transformed}");

        // `return 0 if a`: the predicate is probed, and the
        // body is implied by the true outcome, not by its line.
        let guard_decision = manifest
            .decisions
            .iter()
            .find(|d| d.kind == "if" && d.conditions == ["a"] && d.line == 10)
            .unwrap();
        let outcome_true = format!("{}:outcome:true", guard_decision.id);
        assert!(
            plan.implied.contains_key(&outcome_true),
            "modifier body implied by its outcome"
        );
        assert!(
            shown(&transformed).contains("return 0 if ((a) ? (HIT["),
            "{transformed}"
        );
        // `a&.size`: the receiver is probed.
        assert!(transformed.contains("$__supercov.n("));
        // `case` without `else` gets an else of its own; the one-line `when`
        // body is a probed statement.
        assert!(transformed.contains("else $__supercov.hs("));
        assert!(shown(&transformed).contains("when 1 then HIT["));
        // Endless and empty methods.
        assert!(shown(&transformed).contains("def short = (HIT["));
        assert!(transformed.contains("def empty; $__supercov.hs("));
        // A file that loads without its probes declares what no line implies.
        let probed = &plan.probed;
        assert!(probed.contains(&outcome_true) && probed.contains(&function("empty")));
        assert!(!probed.contains(&statement_on(3)));
    }

    #[test]
    fn ractor_blocks_get_no_probes_and_declare_what_only_probes_could_prove() {
        // A probe inside a Ractor reads a global the Ractor cannot see and
        // raises where the untouched program ran. Nothing is inserted inside
        // the block; the same shapes outside it are probed as ever.
        let source = "def inside(a)\n  Ractor.new(a) { |v| v ? 1 : 2 }.take\nend\n\ndef outside(a)\n  a ? 1 : 2\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/r.rb", source.as_bytes(), &mut probe).unwrap();
        let plan = &obligations.plan;
        let manifest = &obligations.manifest;
        let transformed = String::from_utf8(apply_edits(source.as_bytes(), &plan.edits)).unwrap();
        let block_line = transformed.lines().nth(1).unwrap();
        assert!(
            block_line.ends_with("Ractor.new(a) { |v| v ? 1 : 2 }.take"),
            "no probe inside the Ractor block: {block_line}"
        );
        assert!(
            shown(transformed.lines().nth(5).unwrap()).contains("((a) ? (HIT["),
            "the ternary outside is probed"
        );
        let inside = manifest.decisions.iter().find(|d| d.line == 2).unwrap();
        assert!(
            manifest.unmeasured.contains(&inside.id),
            "the block's ternary leaves the denominator"
        );
        let outside = manifest.decisions.iter().find(|d| d.line == 6).unwrap();
        assert!(!manifest.unmeasured.contains(&outside.id));
        assert!(
            manifest
                .limitations
                .iter()
                .any(|l| l["id"] == RACTOR_BLOCK_LIMITATION && l["line"] == 2)
        );
    }

    #[test]
    fn an_empty_guarded_in_body_takes_its_probe_after_the_guard_wrapper() {
        // net-imap: `in Array if data.all? { ... }` with no body. The guard's
        // decision wrapper closes exactly where the body would start; the
        // body probe must come after it. Found by the corpus sweep.
        let source = "def f(data)\n  case data\n  in String then data = 1\n  in Array if data.all? { _1 > 0 }\n  else\n    raise TypeError\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/g.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        let guard_line = transformed.lines().nth(3).unwrap();
        assert!(
            guard_line.contains(")) then $__supercov.hs("),
            "probe after the wrapper: {guard_line}"
        );
        assert!(
            !guard_line.contains("then $__supercov.hs(")
                || !guard_line.contains("hs(")
                || guard_line.matches(')').count() == guard_line.matches('(').count(),
            "balanced: {guard_line}"
        );
    }

    #[test]
    fn a_class_variable_or_assignment_is_never_read_before_it_exists() {
        let source = "class C\n  def self.ext\n    @@ext ||= {}\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/c.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        let line = transformed.lines().nth(2).unwrap();
        assert!(
            !line.contains(".l("),
            "no read of @@ext before the assignment: {line}"
        );
        assert!(
            line.contains(".pre(") && line.contains(".es("),
            "arrival form: {line}"
        );
    }

    #[test]
    fn a_local_or_and_assignment_is_never_read_before_it_is_declared() {
        // addressable's `normalize_path`: `mod ||= ...` is where `mod` is
        // declared, so a read placed before it is a call to a method `mod`.
        let source = "def f(t)\n  loop do\n    mod ||= t.sub!(\"a\", \"b\")\n    all &&= mod\n    return mod\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/f.rb", source.as_bytes(), &mut probe).unwrap();
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        for line in [2, 3] {
            let line = transformed.lines().nth(line).unwrap();
            assert!(
                !line.contains(".l("),
                "no read before the declaration: {line}"
            );
            assert!(
                line.contains(".pre(") && line.contains(".es("),
                "arrival form: {line}"
            );
        }
    }

    #[test]
    fn a_predicate_ruby_folds_leaves_no_obligations_in_the_dead_arm() {
        // optparse: `if Process.respond_to?(:fork) and false` -- Ruby never
        // compiles the then arm and reports no branch for the ternary inside
        // it, so neither is an obligation; the live operand still runs.
        let source = "def f(x)\n  if x and false\n    x ? 1 : 2\n  end\n  if x or true\n    3\n  else\n    4\n  end\nend\n";
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/f.rb", source.as_bytes(), &mut probe).unwrap();
        let manifest = &obligations.manifest;
        assert!(
            !manifest.decisions.iter().any(|d| d.kind == "ternary"),
            "the dead arm's ternary is not an obligation"
        );
        assert!(
            !manifest.decisions.iter().any(|d| d.kind == "if"),
            "a folded predicate is no decision"
        );
        assert!(
            !manifest.points.iter().any(|p| p.line == 8),
            "the dead else arm holds no statement"
        );
        assert!(
            manifest.points.iter().any(|p| p.line == 6),
            "the live arm does"
        );
    }

    #[test]
    fn rejects_invalid_ruby() {
        let mut probe = 0;
        assert!(matches!(
            build_ruby_obligations("m.rb", b"def x(\n", &mut probe),
            Err(RubyInstrumenterError::Parse(_))
        ));
    }

    /// `text` with each store of a number written `HIT[<number>]`.
    fn shown(text: &str) -> String {
        match split_stored(text) {
            Some((before, number, after)) => format!("{before}HIT[{number}]{}", shown(after)),
            None => text.to_owned(),
        }
    }

    fn probed(source: &str) -> (RubyFileObligations, String) {
        let mut probe = 0;
        let obligations =
            build_ruby_obligations("lib/p.rb", source.as_bytes(), &mut probe).unwrap();
        assert_no_edit_breaks_a_line(&obligations.plan.edits);
        let transformed =
            String::from_utf8(apply_edits(source.as_bytes(), &obligations.plan.edits)).unwrap();
        assert!(
            ruby_prism::parse(transformed.as_bytes())
                .errors()
                .next()
                .is_none(),
            "{transformed}"
        );
        (obligations, transformed)
    }

    #[test]
    fn a_ractor_block_declares_what_its_loop_and_modifier_probes_would_have_proven() {
        let source = "def a(x)\n  x&.size\n  Ractor.new(x) do |y|\n    while y\n      y = nil\n    end\n    a = 1 if y\n  end\nend\n";
        let (obligations, transformed) = probed(source);
        // The probe before the block stays; none is left inside it.
        assert!(
            transformed.contains("$__supercov.n(3, (x))&.size"),
            "{transformed}"
        );
        let block_start = source.find("Ractor.new").unwrap();
        assert!(
            obligations
                .plan
                .edits
                .iter()
                .all(|edit| edit.offset <= block_start)
        );
        let manifest = &obligations.manifest;
        let unmeasured = &manifest.unmeasured;
        for decision in &manifest.decisions {
            assert!(unmeasured.contains(&decision.id), "{}", decision.kind);
        }
        let while_loop = manifest
            .branches
            .iter()
            .find(|branch| branch.kind == "while" && branch.source.starts_with("while"))
            .unwrap();
        assert!(unmeasured.contains(&while_loop.id));
        // The modifier's body was proven by the outcome probe that ran it.
        let body = manifest
            .points
            .iter()
            .find(|point| point.source == "a = 1")
            .unwrap();
        assert!(unmeasured.contains(&body.id), "{unmeasured:?}");
        assert_eq!(manifest.limitations.len(), 1);
    }

    #[test]
    fn a_negation_called_with_arguments_or_a_block_is_a_condition_of_its_own() {
        let source = "def b(x, a)\n  return 1 if a && x.!(1)\n  return 2 if a && x.! { 1 }\n  x.!(2)\n  x.! { 3 }\nend\n";
        let (obligations, _) = probed(source);
        let decisions = obligations
            .manifest
            .decisions
            .iter()
            .map(|decision| (decision.kind.as_str(), decision.conditions.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            [
                ("if", vec!["a".to_owned(), "x.!(1)".to_owned()]),
                ("if", vec!["a".to_owned(), "x.! { 1 }".to_owned()]),
            ]
        );
    }

    #[test]
    fn empty_case_arms_are_probed_where_a_body_would_start() {
        let source = "def c(x)\n  case x\n  in 1\n  in 2 then 3\n  else\n  end\n  case x\n  when 1\n  else\n  end\nend\n";
        let (_, transformed) = probed(source);
        assert!(
            transformed.contains("in 1 then $__supercov.hs("),
            "{transformed}"
        );
        assert!(
            transformed.contains("when 1 then $__supercov.hs("),
            "{transformed}"
        );
        assert_eq!(
            transformed.matches("else $__supercov.hs(").count(),
            2,
            "{transformed}"
        );
    }

    #[test]
    fn a_begin_body_ending_in_a_construct_is_probed_where_each_of_its_arms_ends() {
        let wrapped = |body: &str| {
            format!("def m(x, xs)\n  begin\n{body}\n  rescue StandardError\n    nil\n  end\nend\n")
        };
        let cases = [
            // An `else` that returns: each arm carries the probe.
            (
                "    unless x\n      1\n    else\n      return 2\n    end",
                &["$__supercov.ok(2, (1))", "return $__supercov.ok(2, (2))"][..],
            ),
            // Nothing jumps: the construct is wrapped whole.
            (
                "    begin\n      x\n    rescue ArgumentError\n      1\n    end",
                &["$__supercov.ok(2, (begin"],
            ),
            (
                "    case x\n    when 1 then 2\n    end",
                &["$__supercov.ok(2, (case x"],
            ),
            (
                "    case x\n    when 1 then 2\n    else return 3\n    end",
                &["$__supercov.ok(2, (2))", "return $__supercov.ok(2, (3))"],
            ),
            (
                "    case x\n    in 1 then 2\n    else return 3\n    end",
                &["$__supercov.ok(2, (2))", "return $__supercov.ok(2, (3))"],
            ),
            (
                "    begin\n      return 1\n    rescue StandardError\n      2\n    end",
                &["return $__supercov.ok(2, (", "$__supercov.ok(2, (2))"],
            ),
            // `redo` has no value: the probe goes before it.
            (
                "    xs.each do\n      begin\n        redo\n      rescue StandardError\n        nil\n      end\n    end",
                &["$__supercov.ok0(9); HIT[12]; redo"],
            ),
        ];
        for (body, fragments) in cases {
            let (obligations, transformed) = probed(&wrapped(body));
            for fragment in fragments {
                assert!(
                    shown(&transformed).contains(fragment),
                    "{fragment}\n{transformed}"
                );
            }
            assert!(obligations.manifest.unmeasured.is_empty(), "{transformed}");
        }
        // `alias $a $b` has no expression form: the completion is declared.
        let (obligations, transformed) = probed(&wrapped("    alias $a $b"));
        assert!(!transformed.contains("$__supercov.ok"), "{transformed}");
        assert!(
            obligations
                .manifest
                .unmeasured
                .iter()
                .any(|id| id.ends_with(":success"))
        );
    }

    /// What only a mutant's value or a `||=` probes in a block leaves with it
    /// too, and so do the operands of its decisions.
    #[test]
    fn a_ractor_block_declares_its_assignments_and_nested_conditions() {
        let source = "Ractor.new(1) do |y|\n  @a ||= y + 1\n  p 1 while y && y.b\n  y == 1 ? y.c(1) : 2\nend\n";
        let (obligations, _) = probed(source);
        let manifest = &obligations.manifest;
        // The block's own statement is outside it.
        assert_eq!(obligations.probes.len(), 1, "{:?}", obligations.probes);
        for branch in &manifest.branches {
            assert!(manifest.unmeasured.contains(&branch.id), "{}", branch.kind);
        }
        assert!(manifest.decisions.len() >= 2);
        for decision in &manifest.decisions {
            assert!(manifest.unmeasured.contains(&decision.id));
        }
        assert!(!obligations.plan.unprobed.is_empty());
    }

    /// A decision whose conditions are reached in several ways is seen
    /// condition by condition, a loop's by a method that says it goes on.
    #[test]
    fn a_decision_seen_condition_by_condition_says_which_kind_it_is() {
        for (source, method) in [
            ("p 1 if (a || b) && c\n", "d"),
            ("p 1 while (a || b) && c\n", "w"),
            ("p 1 until (a || b) && c\n", "u"),
        ] {
            let (_, text) = probed(source);
            assert!(
                text.contains(&format!("{RUBY_PROBE_RECEIVER}.{method}(")),
                "{source}: {text}"
            );
        }
    }

    /// Every kind of probe a block can hold leaves with it, and what each
    /// would have proven is declared; an empty block holds none to drop.
    #[test]
    fn a_ractor_block_declares_what_each_kind_of_probe_would_have_proven() {
        let source = "def b(x)\n  Ractor.new(x) do |y|\n    for i in y do\n      i\n    end\n    z = y && y.size\n    w = y&.size\n    begin\n      y.go\n    rescue StandardError\n      nil\n    end\n    case y\n    when 1 then 2\n    end\n    if y then 3 end\n  end\n  Ractor.new { }\nend\n";
        let (obligations, _) = probed(source);
        let first = source.find("Ractor.new").unwrap();
        let first_end = source.find("  Ractor.new { }").unwrap();
        assert!(obligations.plan.edits.iter().all(|edit| {
            let inside = |start: usize, end: usize| (start + 1..end).contains(&edit.offset);
            !inside(first, first_end) && !inside(first_end + 2, source.len() - 4)
        }));
        let manifest = &obligations.manifest;
        let kinds = manifest
            .branches
            .iter()
            .filter(|branch| (3..=16).contains(&branch.line))
            .inspect(|branch| {
                assert!(
                    manifest.unmeasured.contains(&branch.id),
                    "{} {}",
                    branch.kind,
                    branch.source
                );
            })
            .map(|branch| branch.kind.as_str())
            .collect::<BTreeSet<_>>();
        assert!(kinds.len() >= 5, "{kinds:?}");
        for decision in &manifest.decisions {
            assert!(
                manifest.unmeasured.contains(&decision.id),
                "{}",
                decision.kind
            );
        }
    }

    #[test]
    fn only_a_literal_block_on_a_receiverless_refine_or_ractor_new_is_set_apart() {
        let source = "Ractor.new(1)\nRactor.new(&blk)\nx.refine(String) do\nend\nrefine(String)\nrefine(String, &blk)\n";
        let (obligations, transformed) = probed(source);
        assert!(obligations.manifest.limitations.is_empty());
        assert!(!transformed.contains("$__supercov.t("), "{transformed}");
        let source = format!("{source}Ractor.new {{ 1 }}\nrefine(String) do\n  2\nend\n");
        let (obligations, transformed) = probed(&source);
        assert_eq!(obligations.manifest.limitations.len(), 1);
        // A store into a table is a call where the block may refine it.
        assert_eq!(transformed.matches("$__supercov.t(").count(), 1);
    }

    #[test]
    fn a_lambda_body_with_rescue_is_probed_like_a_begin() {
        let source = "l = -> {}\nm = -> do\n  1\nrescue StandardError\n  2\nend\n";
        let (obligations, transformed) = probed(source);
        let begins = obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "begin")
            .map(|branch| branch.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(begins, ["do\n  1\nrescue StandardError\n  2\nend"]);
        assert!(
            transformed.contains("$__supercov.ok(2, (1))"),
            "{transformed}"
        );
        assert!(
            shown(&transformed).contains("$__supercov.h(2, 0); HIT[6]; 2"),
            "{transformed}"
        );
    }

    #[test]
    fn a_literal_predicate_with_an_empty_live_arm_leaves_nothing_to_measure() {
        let source = "x = \"#{}\"\nif true\nend\nif false\n  1\nelse\nend\nunless true\n  2\nend\nunless true\n  3\nelse\nend\nunless false\nend\n";
        let (obligations, transformed) = probed(source);
        // Each statement's own probe, and nothing else.
        assert_eq!(transformed.matches("$__supercov").count(), 6);
        let manifest = &obligations.manifest;
        assert!(manifest.decisions.is_empty() && manifest.branches.is_empty());
        let statements = manifest
            .points
            .iter()
            .map(|point| point.source.lines().next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            statements,
            [
                "x = \"#{}\"",
                "if true",
                "if false",
                "unless true",
                "unless true",
                "unless false"
            ]
        );
    }

    /// Stands in for the runtime: every probe passes its value through.
    const STUB_RUNTIME: &str = "module Supercov; def self.const_missing(name) = const_set(name, []); end\n$__supercov_hits = []\n$__supercov_loop = {}\n$__supercov = Object.new\nclass << $__supercov\n  def b(_k) = 0\n  def c(_k, _i, _before, v) = v\n  %i[d w u f l n ok hm].each { |m| define_method(m) { |_k, v| v } }\n  %i[pre es hs h hm0 p ok0 z].each { |m| define_method(m) { |*| nil } }\nend\n";

    fn ruby_prints(program: &str) -> String {
        use std::io::Write as _;
        let mut child = std::process::Command::new("ruby")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(program.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{program}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The probed program prints what the original printed.
    fn runs_alike(source: &str) -> (RubyFileObligations, String) {
        let (obligations, transformed) = probed(source);
        assert_eq!(
            ruby_prints(&format!("{STUB_RUNTIME}{transformed}")),
            ruby_prints(source),
            "{transformed}"
        );
        (obligations, transformed)
    }

    #[test]
    fn a_conditional_return_completes_only_after_the_condition_and_value() {
        for (guard, completed) in [
            ("if", "[:value, nil, nil]"),
            ("unless", "[nil, nil, :value]"),
        ] {
            let code = format!(
                "def f(c, v)\n  begin\n    return v.call {guard} c.call\n  rescue ArgumentError\n    :raised\n  end\nend\n"
            );
            let cases = "bad = -> { raise ArgumentError }\n[-> { true }, -> { false }, bad].each do |c|\n  p f(c, -> { :value }), f(c, bad)\nend\n";
            let (obligations, transformed) = runs_alike(&(code + cases));
            assert!(obligations.manifest.unmeasured.is_empty(), "{transformed}");
            // One return and two skipped returns completed. The other
            // three calls raised while computing the guard or return value.
            let record = "$completed = []\ndef $__supercov.ok(_key, value)\n  $completed << value\n  value\nend\n";
            let printed = ruby_prints(&format!(
                "{STUB_RUNTIME}{record}{transformed}p $completed\n"
            ));
            assert_eq!(printed.lines().last(), Some(completed), "{transformed}");
        }
    }

    #[test]
    fn negations_ternaries_and_bodies_with_a_rescue_still_run_once_probed() {
        let source = "def pick(x, a, b)\n  return :neg if !(x) && not(a)\n  y = (a || b) ? :yes : :no\n  [y, x&.size]\nend\ndef total(xs)\n  n = 0\n  xs.each do |v|\n    n += v\n  rescue StandardError\n    n = -1\n  end\n  n\nend\ndef twice(x) = x * 2\np pick(nil, nil, 1), pick('ab', 1, nil), pick(nil, 1, nil)\np total([1, 2]), total([nil]), total([]), twice(3)\nv = if false then 1 else 2 end\nw = false ? 3 : (4 if v)\np v, w\n";
        let (obligations, transformed) = runs_alike(source);
        // A block whose body is a `begin` without the keyword is entered at
        // its first statement.
        assert!(
            shown(&transformed).contains("HIT[24]; HIT[29]; $__supercov.ok("),
            "{transformed}"
        );
        let conditions = obligations
            .manifest
            .decisions
            .iter()
            .map(|decision| decision.conditions.clone())
            .collect::<Vec<_>>();
        assert!(
            conditions.contains(&vec!["!x".to_owned(), "!a".to_owned()]),
            "{conditions:?}"
        );
    }

    #[test]
    fn only_parentheses_holding_one_statement_are_seen_through() {
        let parsed = ruby_prism::parse(b"case x\nin (1 | 2) then (y)\nend\nnot()\n");
        let mut parentheses = Vec::new();
        let mut negations = Vec::new();
        struct Find<'a>(&'a mut Vec<String>, &'a mut Vec<Option<String>>);
        impl<'pr> Visit<'pr> for Find<'_> {
            fn visit_parentheses_node(&mut self, node: &ruby_prism::ParenthesesNode<'pr>) {
                let text = |node: Node<'_>| {
                    String::from_utf8_lossy(node.location().as_slice()).into_owned()
                };
                self.0
                    .push(sole_statement(node).map_or("-".to_owned(), text));
                ruby_prism::visit_parentheses_node(self, node);
            }
            fn visit_call_node(&mut self, node: &CallNode<'pr>) {
                let operand = negated(&node.as_node());
                self.1.push(
                    operand.map(|n| String::from_utf8_lossy(n.location().as_slice()).into_owned()),
                );
                ruby_prism::visit_call_node(self, node);
            }
        }
        Find(&mut parentheses, &mut negations).visit(&parsed.node());
        // A pattern's parentheses hold a pattern; `(y)` holds `y`; `not()`
        // negates its empty parentheses.
        assert_eq!(parentheses, ["-", "y", "-"]);
        assert_eq!(negations, [None, None, Some("()".to_owned())]);
    }

    /// Each construct visited twice is declared once: a loop, an iterator,
    /// both `case` forms with an `else`, safe navigation, a logical value, an
    /// operator assignment, a `begin` with a rescue and a rescue modifier.
    #[test]
    fn each_construct_visited_twice_is_declared_once() {
        let source = b"for v in xs\n  v\nend\nxs.each do |x|\n  x\nend\ncase x\nwhen 1 then 2\nelse 5\nend\ncase x\nin Integer then 3\nelse 6\nend\nx&.call\nz = x || y\nh[k] ||= v\nbegin\n  x.call\nrescue StandardError\n  4\nend\nw = x.call rescue 7\n";
        let parsed = ruby_prism::parse(source);
        let program = parsed.node();
        let mut next = 0;
        let mut collector = Collector::new("lib/t.rb", source, &mut next);
        collector.visit(&program);
        let branches = collector.manifest.branches.len();
        let decisions = collector.manifest.decisions.len();
        collector.visit(&program);
        assert_eq!(collector.manifest.branches.len(), branches);
        assert_eq!(collector.manifest.decisions.len(), decisions);
        assert!(branches >= 8, "{branches}");
    }

    #[test]
    fn registering_the_same_node_twice_declares_it_once() {
        let source = b"def m(a, b)\n  a || b\nend\nif a\n  1\nend\n";
        let parsed = ruby_prism::parse(source);
        let program = parsed.node();
        let statements = program
            .as_program_node()
            .unwrap()
            .statements()
            .body()
            .iter()
            .collect::<Vec<_>>();
        let def = statements[0].as_def_node().unwrap();
        let or = || {
            body_statements(def.body())
                .unwrap()
                .body()
                .iter()
                .next()
                .unwrap()
        };
        let predicate = || statements[1].as_if_node().unwrap().predicate();
        let mut next = 0;
        let mut collector = Collector::new("lib/t.rb", source, &mut next);
        for _ in 0..2 {
            collector.def_node(&def);
            collector.statement(&statements[1]);
            collector.lone_decision(predicate(), "if", DecisionProof::default());
        }
        let first = collector.probe_decision(or(), "value", None, Value::Kept);
        assert!(first.is_some());
        assert_eq!(
            collector.probe_decision(or(), "value", None, Value::Kept),
            None
        );
        assert_eq!(collector.manifest.points.len(), 2);
        assert_eq!(collector.manifest.decisions.len(), 2);
        let alternatives = [("a", "a")];
        assert!(collector.branch(0, 1, "k", alternatives).is_some());
        assert_eq!(collector.branch(0, 1, "k", alternatives), None);
        // Each decision's outcome, the `||`, and the one above.
        assert_eq!(collector.manifest.branches.len(), 4);
    }

    #[test]
    fn a_decision_whose_right_operand_already_has_a_branch_derives_no_second_one() {
        let source = b"a || b\n";
        let parsed = ruby_prism::parse(source);
        let program = parsed.node();
        let or = program
            .as_program_node()
            .unwrap()
            .statements()
            .body()
            .iter()
            .next()
            .unwrap();
        let mut next = 0;
        let mut collector = Collector::new("lib/t.rb", source, &mut next);
        let declared = collector.branch(5, 6, "logical-or", [("x", "x")]);
        let key = collector
            .probe_decision(or, "value", None, Value::Kept)
            .unwrap();
        let Some(ProbeTarget::Decision { logical, .. }) = collector.probes.get(&key) else {
            panic!("{:?}", collector.probes);
        };
        assert!(logical.is_empty());
        let ids = collector
            .manifest
            .branches
            .iter()
            .map(|branch| Some(branch.id.clone()))
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&declared));
    }

    /// Every mutant-parity fixture (methods using most of Ruby's syntax)
    /// and a file of the operator assignments and guards no method there
    /// holds, probed with and without value probes, still parses, on the
    /// same lines.
    #[test]
    fn ruby_files_of_every_syntax_probe_into_code_that_parses() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mutant-parity");
        let mut sources: Vec<(String, Vec<u8>)> = std::fs::read_dir(fixtures)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "rb"))
            .map(|path| (path.display().to_string(), std::fs::read(&path).unwrap()))
            .collect();
        sources.push((
            "forms".into(),
            b"def f(list, a, b)\n  list.each { }\n  for x in list; end\n  begin\n    a.call\n  rescue ArgumentError then\n  end\n  unless true then a else b end\n  unless nil then a end\n  return a rescue nil if b\n  c = if 2i then a end\n  d = if 1r then b end\n  e = /a/ == b\n  g = a + b\n  Ractor.new { a + b }\n  h = case a when 1 then 2 else return 3 end\n  return *list if a\n  [c, d, e, g, h]\nend\n"
                .to_vec(),
        ));
        sources.push((
            "writes".into(),
            b"LIMIT ||= 1\nCount &&= 2\n@@total = 1\n$total = 2\ndef w(a, x)\n  @a &&= x\n  $g ||= x\n  a.b ||= x\n  a.b &&= x\n  a[0] &&= x\n  @@c = x\n  $d = x\n  case a\n  in Integer unless x then 1\n  in String if x then 2\n  end\nend\n"
                .to_vec(),
        ));
        for (name, source) in sources {
            for values in [false, true] {
                let mut next = 0;
                let obligations =
                    build_ruby_obligations_with("lib/l.rb", &source, &mut next, values)
                        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
                assert_no_edit_breaks_a_line(&obligations.plan.edits);
                let probed = apply_edits(&source, &obligations.plan.edits);
                let errors = ruby_prism::parse(&probed)
                    .errors()
                    .map(|error| error.message().to_owned())
                    .collect::<Vec<_>>();
                assert!(
                    errors.is_empty(),
                    "{name}: {errors:?}\n{}",
                    String::from_utf8_lossy(&probed)
                );
            }
        }
    }

    /// An insertion's probe keys: each call's first argument, and none for
    /// the receiver named without a call.
    #[test]
    fn ruby_probe_keys_are_read_from_each_call() {
        let text = format!(
            "{RUBY_PROBE_RECEIVER}.s(12); {RUBY_PROBE_RECEIVER}.c(3, 0); {RUBY_PROBE_RECEIVER}"
        );
        assert_eq!(probe_numbers_in(&text), [12, 3]);
    }
}
