//! Supercov-owned Java and Kotlin parsing and obligation discovery.
//!
//! JaCoCo instruments bytecode; Supercov instruments source, for the same
//! reason it does everywhere else. Bytecode branches are the compiler's
//! branches, and a condition the compiler folded away is one no test can be
//! asked about. The denominator has to be the source the author wrote.
//!
//! Java and Kotlin share this module because they share a runtime and most of
//! a model. Where they differ they differ sharply, and each difference is
//! named at the point it matters rather than hidden behind a trait.

use std::collections::BTreeMap;

use tree_sitter::{Node, Parser};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};
use crate::go_instrumenter::{GoEdit, GoProbe, GoProbeTarget};
use crate::kotlin_conditions::{self, Names};

/// The runtime class instrumented source calls.
pub const RUNTIME_CLASS: &str = "com.supercorp.supercov.Supercov";
/// The array probes store into, qualified so no import is needed.
pub const HITS: &str = "com.supercorp.supercov.Supercov.HITS";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum JvmLanguage {
    Java,
    Kotlin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JvmInstrumenterError {
    Parse(String),
}

impl std::fmt::Display for JvmInstrumenterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JvmInstrumenterError::Parse(detail) => write!(f, "JVM parse error: {detail}"),
        }
    }
}

pub fn parse(
    source: &str,
    language: JvmLanguage,
) -> Result<tree_sitter::Tree, JvmInstrumenterError> {
    let mut parser = Parser::new();
    let grammar = match language {
        JvmLanguage::Java => tree_sitter_java::LANGUAGE.into(),
        JvmLanguage::Kotlin => crate::kotlin_grammar::language().into(),
    };
    parser
        .set_language(&grammar)
        .expect("the JVM grammars are built for this tree-sitter");
    let mut read = |source: &str| {
        parser
            .parse(source, None)
            .expect("a parser given its language and no time limit returns a tree")
    };
    let mut tree = read(source);
    if tree.root_node().has_error() && language == JvmLanguage::Java {
        tree = read(&without_varargs_annotations(source));
    }
    if tree.root_node().has_error() {
        return Err(JvmInstrumenterError::Parse(
            crate::go_instrumenter::parse_failure(&tree, source),
        ));
    }
    Ok(tree)
}

/// Java with the annotations before a `...` blanked out, every byte in its
/// place: `T @NonNull ... elements`, which the grammar does not read.
fn without_varargs_annotations(source: &str) -> String {
    let mut out = source.to_owned();
    for (at, _) in source.match_indices("...") {
        let mut end = at;
        loop {
            let before = source[..end].trim_end();
            let name = before
                .trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
            if name.len() == before.len() || !name.ends_with('@') {
                break;
            }
            let start = name.len() - 1;
            out.replace_range(start..before.len(), &" ".repeat(before.len() - start));
            end = start;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct JvmFileObligations {
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    pub edits: Vec<GoEdit>,
    pub decision_widths: Vec<u8>,
    /// Each statement and function point's id, kind and byte range: what a
    /// mutant is linked to (`jvm_mutants`).
    pub point_spans: Vec<(String, PointKind, usize, usize)>,
}

/// Statements Java nests directly inside a block. A declaration that cannot
/// execute carries no coverage question and is absent rather than uncovered.
fn is_java_statement(kind: &str) -> bool {
    matches!(
        kind,
        "assert_statement"
            | "break_statement"
            | "continue_statement"
            | "do_statement"
            | "enhanced_for_statement"
            | "expression_statement"
            | "for_statement"
            | "if_statement"
            | "labeled_statement"
            | "local_variable_declaration"
            | "return_statement"
            | "switch_expression"
            | "synchronized_statement"
            | "throw_statement"
            | "try_statement"
            | "try_with_resources_statement"
            | "while_statement"
            | "yield_statement"
    )
}

/// The kinds tree-sitter's Kotlin grammar actually produces in statement
/// position, which are not the ones the language's own vocabulary suggests.
///
/// Everything in Kotlin is an expression, so a `return` is a
/// `return_expression` and a `y--` is a `unary_expression`. `break` and
/// `continue` are stranger still: the grammar gives them no kind of their own
/// and reports them as identifiers, so they are recognised by their text.
/// Matching identifiers in general would put a probe before every bare name.
fn is_kotlin_statement(node: Node, source: &str) -> bool {
    match node.kind() {
        "assignment"
        | "call_expression"
        | "do_while_statement"
        | "for_statement"
        | "if_expression"
        | "property_declaration"
        | "return_expression"
        | "throw_expression"
        | "try_expression"
        | "unary_expression"
        | "when_expression"
        | "while_statement" => true,
        "identifier" => matches!(source[node.byte_range()].trim(), "break" | "continue"),
        _ => false,
    }
}

struct Collector<'a> {
    file: &'a str,
    source: &'a str,
    language: JvmLanguage,
    next_probe: &'a mut u64,
    edits: Vec<GoEdit>,
    points: Vec<PointMeta>,
    branches: Vec<BranchMeta>,
    decisions: Vec<DecisionMeta>,
    probes: BTreeMap<u64, GoProbe>,
    limitations: Vec<serde_json::Value>,
    widths: Vec<u8>,
    point_spans: Vec<(String, PointKind, usize, usize)>,
    /// How many decisions the project already numbered before this file. The
    /// runtime holds one decision-state array for the whole run, so an index
    /// that meant "the first decision in this file" would land on every other
    /// file's first decision too.
    decision_base: u32,
    /// Whether branches are measured: unless the run left them out
    /// (`--metric lines`), when no branch or loop outcome and no decision's
    /// conditions are probed. The limitations a run of every kind declares
    /// are declared all the same, so both runs' statements and completeness
    /// read alike. A run that lists its mutants places every probe.
    branches_measured: bool,
    /// A Kotlin file's names, for what its equalities leave not null.
    names: Names,
}

impl Collector<'_> {
    fn id(&mut self, node: Node, kind: &str) -> String {
        let language = match self.language {
            JvmLanguage::Java => "java",
            JvmLanguage::Kotlin => "kotlin",
        };
        crate::go_instrumenter::stable_obligation_id(
            language,
            self.file,
            kind,
            node.start_byte(),
            node.end_byte(),
        )
    }

    /// A limitation's identity. The contract requires one, and requires it to
    /// be unique: a manifest whose limitations cannot be told apart cannot say
    /// which surface each one is about, so the reader refuses the run rather
    /// than present a list nobody can act on.
    fn limitation_id(&mut self, node: Node, kind: &str) -> String {
        self.id(node, kind)
    }

    fn probe(&mut self, target: GoProbeTarget, at: usize) -> u64 {
        *self.next_probe += 1;
        let id = *self.next_probe;
        self.probes.insert(
            id,
            GoProbe {
                id,
                target,
                at,
                by: Vec::new(),
            },
        );
        id
    }

    fn edit(&mut self, at: usize, rank: i32, text: String) {
        self.edits.push(GoEdit { at, rank, text });
    }

    fn position(&self, node: Node) -> (usize, usize) {
        let start = node.start_position();
        (start.row + 1, start.column + 1)
    }

    /// The first line of `node`, which is enough to name a statement.
    fn text(&self, node: Node) -> String {
        self.source[node.byte_range()]
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned()
    }

    /// All of `node`, however many lines it takes: what a decision is
    /// declared with. The runs that would show each of its conditions are
    /// read from it (`decision_shape`), operators and all.
    fn whole_text(&self, node: Node) -> String {
        self.source[node.byte_range()].trim().to_owned()
    }

    /// A probe in statement position. Java needs the semicolon; Kotlin's
    /// newline-terminated statements do not mind one either way, and writing
    /// it keeps a probe and the statement it precedes on one line so neither
    /// moves the other's reported position.
    fn store(&mut self, at: usize, probe: u64) {
        // Kotlin resolves an indexed assignment as a call to set. A static
        // method with one argument gives its compiler less work at each site.
        let text = match self.language {
            JvmLanguage::Java => format!("{HITS}[{probe}] = 2; "),
            JvmLanguage::Kotlin => format!("{RUNTIME_CLASS}.hit({probe}); "),
        };
        self.edit(at, 100, text);
    }

    fn add_point(&mut self, node: Node, kind: PointKind, label: Option<String>) {
        let (line, column) = self.position(node);
        let id = self.id(
            node,
            match kind {
                PointKind::Function => "function",
                PointKind::Statement => "statement",
            },
        );
        let target = match kind {
            PointKind::Function => GoProbeTarget::Function { id: id.clone() },
            PointKind::Statement => GoProbeTarget::Statement { id: id.clone() },
        };
        // A contract has to stay the first statement, so the probe that
        // records the function being entered goes after it instead of before.
        let mut after_contract = false;
        let at = match kind {
            PointKind::Function => match body_block(node, self.language) {
                Some(body) => match opening_contract(body, self.source, self.language) {
                    Some(contract) => {
                        after_contract = true;
                        contract.end_byte()
                    }
                    None => body.start_byte() + 1,
                },
                // An expression-bodied Kotlin function has no block to open.
                // Its expression is still measured; the function itself simply
                // has nowhere to record being entered.
                None => return,
            },
            PointKind::Statement => annotated_start(node, self.language),
        };
        let probe = self.probe(target, at);
        if after_contract {
            // Kotlin separates statements by newline, and this one follows the
            // contract on its own line, so it needs the semicolon written. One
            // after it could meet the source's own: Kotlin reads `;;` as one
            // token, which no statement takes.
            self.edit(at, 100, format!("; {HITS}[{probe}] = 2"));
        } else {
            self.store(at, probe);
        }
        self.point_spans
            .push((id.clone(), kind.clone(), node.start_byte(), node.end_byte()));
        self.points.push(PointMeta {
            id,
            kind,
            file: self.file.to_owned(),
            line,
            column,
            source: self.text(node),
            label,
        });
    }

    fn add_branch(&mut self, node: Node, kind: &str, labels: &[&str]) -> Vec<u64> {
        let pairs = labels
            .iter()
            .map(|label| (*label, *label))
            .collect::<Vec<_>>();
        self.add_branch_named(node, kind, &pairs)
    }

    /// `add_branch` with an id suffix of its own for each outcome's label.
    fn add_branch_named(&mut self, node: Node, kind: &str, labels: &[(&str, &str)]) -> Vec<u64> {
        let id = self.id(node, "branch");
        let source = self.text(node);
        self.declare_branch(node, id, ".", kind, source, labels)
    }

    /// The branch `condition` decides, true or false: `node`'s, or, where the
    /// condition is compound, its decision's outcome. That one is named
    /// `<decision id>:outcome` and placed at the decision, as in every other
    /// language: the report makes a branch of that name for a decision
    /// declared without one, and would count both outcomes twice.
    fn add_outcomes(&mut self, node: Node, condition: Node, kind: &str) -> Vec<u64> {
        let mut leaves = Vec::new();
        condition_nodes(condition, self.source, &mut leaves);
        if leaves.len() < 2 {
            return self.add_branch(node, kind, &["true", "false"]);
        }
        let id = format!("{}:outcome", self.id(condition, "decision"));
        let source = self.whole_text(condition);
        let labels = [("true", "true"), ("false", "false")];
        self.declare_branch(condition, id, ":", kind, source, &labels)
    }

    /// Declares the branch `id` at `node`, with an alternative and a probe
    /// for each outcome: `id`, `joint` and the outcome's suffix is its name.
    fn declare_branch(
        &mut self,
        node: Node,
        id: String,
        joint: &str,
        kind: &str,
        source: String,
        labels: &[(&str, &str)],
    ) -> Vec<u64> {
        let (line, column) = self.position(node);
        let mut probes = Vec::new();
        let alternatives = labels
            .iter()
            .map(|(suffix, label)| {
                let alternative = format!("{id}{joint}{suffix}");
                probes.push(self.probe(
                    GoProbeTarget::Alternative {
                        branch: id.clone(),
                        alternative: alternative.clone(),
                    },
                    node.start_byte(),
                ));
                BranchAlternativeMeta {
                    id: alternative,
                    label: (*label).to_owned(),
                }
            })
            .collect();
        self.branches.push(BranchMeta {
            id,
            kind: kind.to_owned(),
            file: self.file.to_owned(),
            line,
            column,
            source,
            alternatives,
        });
        probes
    }

    /// Registers a decision of two conditions or more and observes them:
    /// returns its index, and whether each of its ends is a probe (`bk`)
    /// rather than each of its conditions observed (`c`, `bd`). `arms` are
    /// the probes of the branch it decides, true and false.
    fn add_decision(&mut self, node: Node, kind: &str, arms: &[u64]) -> Option<(usize, bool)> {
        let mut leaves = Vec::new();
        condition_nodes(node, self.source, &mut leaves);
        if leaves.len() < 2 {
            return None;
        }
        let conditions = leaves
            .iter()
            .map(|leaf| self.source[leaf.byte_range()].trim().to_owned())
            .collect::<Vec<_>>();
        let (line, column) = self.position(node);
        let id = self.id(node, "decision");
        let index = self.decision_base as usize + self.widths.len();
        self.widths.push(leaves.len().min(64) as u8);
        let groups =
            (self.language == JvmLanguage::Java && !assigns(node) && leaves.len() <= CHAIN_WIDTH)
                .then(|| path_groups(node, self.source))
                .flatten();
        let path = groups.is_some();
        if let Some((groups, last)) = &groups {
            self.path_edits(groups, *last, index as u32, arms);
        }
        // A decision has a leaf at least.
        leaves
            .iter()
            .enumerate()
            .filter(|_| !path)
            .for_each(|(position, leaf)| {
                // Java and Kotlin both evaluate an argument only when the call is
                // reached, so a wrapped right-hand operand runs exactly when the
                // unwrapped one would have.
                let call = self.recorder("c", kotlin_conditions::CONDITION);
                // Keep the earlier operands on the caller's stack. The
                // operand itself can enter this same decision recursively.
                let call = format!("{call}({index}, {position}, ");
                if position == 0 {
                    self.wrap(*leaf, 20, &format!("{call}0L, "));
                } else {
                    let prefix = format!("{RUNTIME_CLASS}.prefix({index})");
                    if self.language == JvmLanguage::Java && may_assign(*leaf, self.source) {
                        self.wrap_assigning_operand(*leaf, &call, &prefix);
                    } else {
                        self.wrap(*leaf, 20, &format!("{call}{prefix}, "));
                    }
                }
            });
        self.decisions.push(DecisionMeta {
            id,
            file: self.file.to_owned(),
            line,
            column,
            source: self.whole_text(node),
            conditions,
            kind: kind.to_owned(),
        });
        Some((index, path))
    }

    /// Writes `call`, which ends where its last argument goes, around a
    /// condition whose value it takes and gives back. The rank orders it among
    /// what else opens at the condition's start, the inner the higher.
    ///
    /// Java's compiler reads `&&`, `||`, `!` and `?:` to learn what a
    /// condition has assigned by the time it holds, or fails: `while
    /// (!stopped() && (n = in.read(buffer)) >= 0) out.write(buffer, 0, n);`
    /// compiles because `n` is assigned whenever the loop runs its body. A
    /// call's result tells it nothing of the kind, so where one of those
    /// decides whether an assignment runs, the outcome is recorded in the arms
    /// of a conditional on the condition instead: `(d ? call(.., true) || true
    /// : call(.., false) && false)` has assigned, when true and when false,
    /// exactly what `d` has.
    ///
    /// Kotlin's compiler reads a condition to narrow types after it, which a
    /// helper with a contract lets it do (`kotlin_conditions`).
    fn wrap(&mut self, node: Node, rank: i32, call: &str) {
        let (open, close) = match self.language {
            JvmLanguage::Java if may_assign(node, self.source) => (
                "((".to_owned(),
                format!(") ? {call}true) || true : {call}false) && false)"),
            ),
            JvmLanguage::Java => (call.to_owned(), ")".to_owned()),
            JvmLanguage::Kotlin => {
                let known = kotlin_conditions::not_null(node, self.source, &self.names)
                    .map_or(String::new(), |known| known.arguments());
                (format!("{call}{known}"), ")".to_owned())
            }
        };
        self.edit(node.start_byte(), rank, open);
        // The inner the lower: a decision's end is its last condition's.
        self.edit(node.end_byte(), 40 - rank, close);
    }

    /// In Java an operand can assign a local only on the path to one
    /// result. The recorder then goes in the two arms *after* the operand
    /// (see `wrap`), but its prefix must still be saved *before* it runs.
    /// The assignment followed by `|| true` always continues into the
    /// operand, including for Java's definite assignment analysis.
    fn wrap_assigning_operand(&mut self, node: Node, call: &str, prefix: &str) {
        let statement = std::iter::successors(node.parent(), Node::parent)
            .take_while(|n| {
                !matches!(
                    n.kind(),
                    "lambda_expression" | "field_declaration" | "explicit_constructor_invocation"
                )
            })
            .find(|n| in_statement_position(*n, self.source, self.language));
        let Some(statement) = statement else {
            // No enclosing statement in this scope: there is no unassigned
            // local whose value can depend on this operand's result.
            self.edit(node.start_byte(), 20, format!("{call}{prefix}, "));
            self.edit(node.end_byte(), 20, ")".into());
            return;
        };
        let mut saved = format!("$supercov${}", node.start_byte());
        while self.source.contains(&saved) {
            saved.push('$');
        }
        self.edit(statement.start_byte(), 0, format!("long {saved}; "));
        self.edit(
            node.start_byte(),
            20,
            format!("(((({saved} = {prefix}) == 0L || true) && ("),
        );
        self.edit(
            node.end_byte(),
            20,
            format!(")) ? {call}{saved}, true) || true : {call}{saved}, false) && false)"),
        );
    }

    /// What records a condition: the runtime's method, or Kotlin's helper.
    fn recorder(&self, method: &str, helper: &str) -> String {
        match self.language {
            JvmLanguage::Java => format!("{RUNTIME_CLASS}.{method}"),
            JvmLanguage::Kotlin => helper.to_owned(),
        }
    }

    /// Writes a path decision (`path_groups`) as nested conditionals
    /// whose ends are probes: `a && b` becomes `a ? path("&&", b ? E :
    /// E) : E`, `a || b` becomes `a ? E : path("||", b ? E : E)`. The same
    /// conditions run in the same order, each only when the original would
    /// have reached it. The operator cannot be taken out of the source, so it
    /// becomes the text of `path`'s first argument, which ignores it.
    ///
    /// Each conditional is cast to `int`: `javac` types a bare one that is
    /// an argument twice, so nested in one another they took twice as long
    /// for each condition, and a decision of fourteen over a minute.
    fn path_edits(&mut self, groups: &[PathGroup], last: usize, decision: u32, arms: &[u64]) {
        let at = groups[0].operators[0].start_byte();
        let mut probes = Vec::new();
        // In the order of the vectors: by how many conditions were evaluated,
        // false before true.
        let mut end = |evaluated: u64, values: u64, outcome: bool| {
            let vector = evaluated
                | (values << CHAIN_VALUE_SHIFT)
                | (u64::from(outcome) << CHAIN_OUTCOME_SHIFT);
            *self.next_probe += 1;
            let id = *self.next_probe;
            let alternative = arms[usize::from(!outcome)] as u32;
            let target = GoProbeTarget::End {
                decision,
                vector,
                alternative,
            };
            probes.push((
                id,
                GoProbe {
                    id,
                    target,
                    at,
                    by: Vec::new(),
                },
            ));
            id * 2 + u64::from(outcome)
        };
        let mut edits = Vec::new();
        let mut tails: Vec<(usize, String)> = Vec::new();
        let (mut evaluated, mut values, mut position) = (0u64, 0u64, 0u32);
        // Each group is the last operand of the one around it, so when one
        // is decided the decision is too, and the same way. A decision has
        // an operator at least.
        groups
            .iter()
            .flat_map(|group| {
                group
                    .operators
                    .iter()
                    .map(move |operator| (group, operator))
            })
            .for_each(|(group, operator)| {
                let bit = 1u64 << position;
                evaluated |= bit;
                position += 1;
                let open = format!("{RUNTIME_CLASS}.path(\"");
                if group.and {
                    // The condition before a `&&` false ends it false.
                    let stop = end(evaluated, values, false);
                    edits.push((operator.start_byte(), 20, format!("? {open}")));
                    tails.push((group.end, format!(")) : {stop}")));
                    values |= bit;
                } else {
                    let stop = end(evaluated, values | bit, true);
                    edits.push((operator.start_byte(), 20, format!("? {stop} : {open}")));
                    tails.push((group.end, "))".to_owned()));
                }
                edits.push((operator.end_byte(), 4, "\", (int) (".to_owned()));
            });
        let bit = 1u64 << position;
        let no = end(evaluated | bit, values, false);
        let yes = end(evaluated | bit, values | bit, true);
        tails.push((last, format!(" ? {yes} : {no}")));
        // Innermost first: the last condition's ends, then each operator's.
        let mut merged: Vec<(usize, String)> = Vec::new();
        tails.into_iter().rev().for_each(|(at, text)| {
            match merged.iter_mut().find(|(existing, _)| *existing == at) {
                Some((_, joined)) => joined.push_str(&text),
                None => merged.push((at, text)),
            }
        });
        edits.extend(merged.into_iter().map(|(at, text)| (at, 21, text)));
        edits
            .into_iter()
            .for_each(|(at, rank, text)| self.edit(at, rank, text));
        self.probes.extend(probes);
    }

    /// Give a branch arm somewhere to record itself.
    ///
    /// `if (x) return;` has no block, so a probe before the statement would
    /// leave it outside the `if` entirely: it would run unconditionally while
    /// the return stayed guarded, and the report would claim the arm was
    /// taken. Braces are the only honest fix.
    ///
    /// The arm also needs its own point. Walking never reaches it, because a
    /// statement is recognised by its parent being a block and this one's
    /// parent is the branch.
    /// Record which way a branch went from inside its arms, for a condition
    /// that cannot be wrapped.
    ///
    /// An `if` with no `else` has nowhere to record being false, so one is
    /// added holding nothing but the probe. An empty else changes no
    /// behaviour: it is the branch the program already took.
    fn record_arms(&mut self, node: Node, language: JvmLanguage, probes: &[u64]) {
        let (consequence, alternative) = arms(node, language);
        [consequence, alternative]
            .into_iter()
            .zip(probes)
            .for_each(|(arm, probe)| {
                match arm {
                    // `ensure_block` has already braced an unbraced arm, and a
                    // store ranked above that brace lands inside it.
                    Some(arm) if arm.kind() == "block" => self.store(arm.start_byte() + 1, *probe),
                    Some(arm) => self.store(arm.start_byte(), *probe),
                    // Ranked above the brace `ensure_block` may have added at
                    // this same offset. Edits at one offset are applied highest
                    // rank first and each pushes the last to the right, so a
                    // lower rank here would put the `else` inside the braces
                    // rather than after them -- which is what an unbraced arm on
                    // one line produced, and it is not Kotlin.
                    None => self.edit(
                        node.end_byte(),
                        closing_rank(node) - 5,
                        format!(" else {{ {HITS}[{probe}] = 2; }}"),
                    ),
                }
            });
    }

    /// Braces a loop's body, where it has one: `while (step());` may not.
    fn ensure_body(&mut self, node: Node) {
        if let Some(body) = loop_body(node) {
            self.ensure_block(body);
        }
    }

    fn ensure_block(&mut self, node: Node) {
        if node.kind() == "block" {
            return;
        }
        // An `if` braced here (an `else if`, or one nested unbraced in
        // another) may add an `else` of its own at its end (`record_arms`), and
        // so may the `if` around it. Each `else` belongs to its own `if`: the
        // brace closing around this one goes after this one's `else` and
        // before the enclosing one's, which `closing_rank` orders by depth.
        // `else { if (b) {...} else {...} }`, not `else { if (b) {...} } else
        // {...}`, which does not compile.
        let closing = if matches!(node.kind(), "if_statement" | "if_expression") {
            closing_rank(node)
        } else {
            60
        };
        self.edit(node.start_byte(), 60, "{ ".to_owned());
        self.edit(node.end_byte(), closing, " }".to_owned());
        if is_statement(node, self.source, self.language) {
            // Ranked above the brace so that applying right to left leaves the
            // brace outermost and the probe within it.
            self.add_point(node, PointKind::Statement, None);
        }
    }
}

/// A loop's body: a block or one statement. Java's grammar names it; in
/// Kotlin's it follows the `)`, or a `do`.
fn loop_body(node: Node) -> Option<Node> {
    node.child_by_field_name("body").or_else(|| {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .skip_while(|child| !matches!(child.kind(), ")" | "do"))
            .skip(1)
            .find(|child| !child.is_extra())
            .filter(|body| body.is_named())
    })
}

/// The rank of what closes at an `if`'s end: its added `else` just below it,
/// the brace around it at it. Deeper nodes rank lower, and edits at one
/// offset are applied highest rank first with each pushing the last right, so
/// what a nested `if` closes ends up inside what the enclosing one closes.
fn closing_rank(node: Node) -> i32 {
    let depth = std::iter::successors(node.parent(), Node::parent).count() as i32;
    100_000 - 10 * depth
}

/// The block a function's statements live in, if it has one.
///
/// Java names the field; Kotlin's grammar does not. It puts an unnamed
/// `function_body` between the declaration and the block, so asking for the
/// `body` field there answers nothing and every Kotlin function goes
/// unmeasured — silently, because a function with no block is a real thing in
/// Kotlin and the caller treats the absence as one.
fn body_block<'t>(node: Node<'t>, language: JvmLanguage) -> Option<Node<'t>> {
    let body = node.child_by_field_name("body").or_else(|| {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .find(|child| matches!(child.kind(), "function_body" | "block"))
    })?;
    match language {
        JvmLanguage::Java => (body.kind() == "block").then_some(body),
        // A Kotlin function's body is always a `function_body`, holding its
        // block or its expression.
        JvmLanguage::Kotlin => {
            let mut cursor = body.walk();
            body.children(&mut cursor)
                .find(|child| child.kind() == "block")
        }
    }
}

/// Flatten a boolean expression into its independent conditions.
///
/// `&&` and `||` are the only short-circuiting operators either language has,
/// so they are the only ones that split a decision. `!` negates a condition
/// rather than introducing one, and parentheses are transparent. Java's
/// non-short-circuiting `&` and `|` deliberately do not split: both operands
/// always run, so neither can independently affect the outcome in the sense
/// MC/DC means.
/// Widest decision whose ends are probes: past it, `bd` records no vector.
const CHAIN_WIDTH: usize = 24;
/// Where `bd` puts a vector's values and its outcome; the conditions
/// evaluated take the bits below the values.
const CHAIN_VALUE_SHIFT: u32 = 24;
const CHAIN_OUTCOME_SHIFT: u32 = 48;

/// One run of a single operator in a path decision: `a && b && c`, parsed
/// as `(a && b) && c`. Its operators, left to right, and where it ends.
struct PathGroup<'t> {
    and: bool,
    operators: Vec<Node<'t>>,
    end: usize,
}

/// The groups of a decision every condition of which is reached by one path
/// only, outermost first, and where its last condition ends; `None` for any
/// other decision. Within a group every operand but the last is a single
/// condition, and the last is a condition or the next group: `a && b && c`
/// and `a || (b && c)`, but not `(a || b) && c`, where `c` follows both a
/// true `a` and a true `b`. Such a decision is written as nested conditionals
/// without repeating any of its text.
fn path_groups<'t>(node: Node<'t>, source: &str) -> Option<(Vec<PathGroup<'t>>, usize)> {
    let mut groups = Vec::new();
    let mut root = without_parentheses(node);
    // A decision of two conditions has an operator at its root.
    let mut operator = logical_operator(root, source).expect("a decision's operator");
    loop {
        let mut operators = Vec::new();
        let mut current = root;
        // `a && b && c` nests to the left; parentheses there would close
        // the group early, so only the unparenthesised nesting continues it.
        loop {
            // A logical expression has both its operands and its operator.
            operators.push(
                current
                    .child_by_field_name("operator")
                    .expect("an operator"),
            );
            // The root's right operand is the group's last, which may be the
            // next group; every other operand is a single condition.
            let right = current
                .child_by_field_name("right")
                .expect("a right operand");
            if current != root && logical_operator(without_parentheses(right), source).is_some() {
                return None;
            }
            let left = current.child_by_field_name("left").expect("a left operand");
            if logical_operator(left, source) == Some(operator) {
                current = left;
                continue;
            }
            if logical_operator(without_parentheses(left), source).is_some() {
                return None;
            }
            break;
        }
        operators.reverse();
        groups.push(PathGroup {
            and: operator == "&&",
            operators,
            end: root.end_byte(),
        });
        let right = root.child_by_field_name("right").expect("a right operand");
        root = without_parentheses(right);
        match logical_operator(root, source) {
            Some(next) => operator = next,
            // The last condition ends after any parentheses around it:
            // inside them, `(c ? x : y) ? K : K` would attach to `y`.
            None => return Some((groups, right.end_byte())),
        }
    }
}

/// `&&` or `||` when `node` is one.
fn logical_operator<'s>(node: Node, source: &'s str) -> Option<&'s str> {
    is_logical(node, source).then(|| {
        let operator = node.child_by_field_name("operator").expect("an operator");
        &source[operator.byte_range()]
    })
}

fn without_parentheses(node: Node) -> Node {
    let mut node = node;
    while node.kind() == "parenthesized_expression" {
        node = first_named_child(node).expect("parentheses hold an expression");
    }
    node
}

fn condition_nodes<'t>(node: Node<'t>, source: &str, out: &mut Vec<Node<'t>>) {
    match node.kind() {
        "binary_expression" => {
            let operator = node
                .child_by_field_name("operator")
                .map(|op| &source[op.byte_range()])
                .unwrap_or("");
            if operator == "&&" || operator == "||" {
                // The grammar gives every binary expression both operands.
                // A binary expression has both its operands.
                ["left", "right"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .for_each(|operand| condition_nodes(operand, source, out));
                return;
            }
            out.push(node);
        }
        // A tree with no error holds an expression in parentheses.
        "parenthesized_expression" => condition_nodes(
            first_named_child(node).expect("parentheses hold an expression"),
            source,
            out,
        ),
        _ => out.push(node),
    }
}

/// The `contract { ... }` a Kotlin function body may open with.
///
/// Kotlin requires a contract to be the *first* statement of its function --
/// "Contract should be the first statement" is an error, not a warning -- so a
/// probe written at the top of the body stops the function compiling, and
/// moshi's `knownNotNull` is exactly that shape. The function probe goes after
/// the contract instead, which records the same event: a contract block is
/// erased before bytecode and cannot throw, so reaching it and reaching the
/// statement after it cannot come apart. For the same reason the contract
/// takes no statement obligation of its own -- it is a declaration the
/// compiler reads, not code that runs.
fn opening_contract<'tree>(
    body: Node<'tree>,
    source: &str,
    language: JvmLanguage,
) -> Option<Node<'tree>> {
    if language != JvmLanguage::Kotlin {
        return None;
    }
    let first = first_named_child(body)?;
    if first.kind() != "call_expression" {
        return None;
    }
    let callee = first.child(0).expect("a call has its callee");
    matches!(
        source[callee.byte_range()].trim(),
        "contract" | "kotlin.contracts.contract"
    )
    .then_some(first)
}

/// Whether this node *is* the contract its block opens with.
fn is_opening_contract(node: Node, source: &str, language: JvmLanguage) -> bool {
    node.parent()
        .and_then(|parent| opening_contract(parent, source, language))
        .is_some_and(|contract| contract.id() == node.id())
}

/// Whether the compiler has to see this condition to compile the code around
/// it.
///
/// Some conditions are not only values: the compiler reads them and narrows a
/// type in the branch that follows. Java's pattern `instanceof` binds a name
/// whose scope is decided by flow analysis; Kotlin's `is` and its null
/// comparisons produce smart casts. Wrapping such a condition in a call leaves
/// an ordinary boolean expression, the narrowing never happens, and the code
/// after it stops compiling -- `cannot find symbol: variable s`, `unresolved
/// reference on receiver of type Any?`.
///
/// This is not a corner. Pattern `instanceof` is how Java has been written
/// since 16, and `x != null` guards a great deal of Kotlin.
fn narrows_a_type(node: Node, collector: &Collector) -> bool {
    let source = collector.source;
    let narrows = match collector.language {
        // A binding gives the pattern a name to scope; without one the
        // condition is an ordinary value. Java spells a binding two ways: a
        // trailing name (`o instanceof String s`) and a record pattern, which
        // deconstructs into names of its own (`o instanceof R(int a)`) and
        // carries no name field at all.
        JvmLanguage::Java => {
            node.kind() == "instanceof_expression"
                && (node.child_by_field_name("name").is_some() || {
                    let mut cursor = node.walk();
                    node.children(&mut cursor)
                        .any(|child| child.kind().ends_with("_pattern"))
                })
        }
        // A Kotlin smart cast also follows a null check, a library call whose
        // contract implies one (`!s.isNullOrEmpty() && s.length > 1` compiles
        // only while the first operand stays as written), and an equality on
        // a safe cast (`(x as? String)?.length == 3`).
        JvmLanguage::Kotlin => {
            node.kind() == "is_expression"
                || kotlin_conditions::not_null(node, source, &collector.names)
                    .is_some_and(|known| known.cast)
                || (node.kind() == "call_expression"
                    && ["isNullOrEmpty", "isNullOrBlank"].iter().any(|name| {
                        node.children(&mut node.walk())
                            .next()
                            .is_some_and(|callee| {
                                source[callee.byte_range()].trim_end().ends_with(name)
                            })
                    }))
                || (node.kind() == "binary_expression"
                    && matches!(
                        node.child_by_field_name("operator")
                            .map(|operator| source[operator.byte_range()].trim())
                            .unwrap_or_default(),
                        "==" | "!="
                    )
                    && ["left", "right"].iter().any(|side| {
                        node.child_by_field_name(side)
                            .is_some_and(|side| source[side.byte_range()].trim() == "null")
                    }))
        }
    };
    if narrows {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(Node::is_named)
        .any(|child| narrows_a_type(child, collector))
}

/// An `if`'s two arms.
///
/// Java names them; Kotlin's grammar does not, so there they are the named
/// children either side of the `else` keyword. Asking Kotlin for a field it
/// has no name for answers nothing, which silently left its unbraced arms
/// unmeasured and, worse, made a branch recorded from its arms write two
/// `else` blocks onto one `if`.
fn arms<'t>(node: Node<'t>, language: JvmLanguage) -> (Option<Node<'t>>, Option<Node<'t>>) {
    match language {
        JvmLanguage::Java => (
            node.child_by_field_name("consequence"),
            node.child_by_field_name("alternative"),
        ),
        JvmLanguage::Kotlin => {
            let condition = node
                .child_by_field_name("condition")
                .map(|c| c.byte_range());
            let mut cursor = node.walk();
            let children = node.children(&mut cursor).collect::<Vec<_>>();
            let otherwise = children.iter().position(|child| child.kind() == "else");
            let arm = |child: &&Node<'t>| {
                child.is_named() && !child.is_extra() && Some(child.byte_range()) != condition
            };
            (
                children
                    .iter()
                    .take(otherwise.unwrap_or(children.len()))
                    .find(arm)
                    .copied(),
                otherwise.and_then(|at| children.iter().skip(at + 1).find(arm).copied()),
            )
        }
    }
}

/// The expression inside `if (...)`. Java's grammar makes its condition a
/// parenthesized expression; Kotlin's holds the expression itself.
fn condition_of<'t>(node: Node<'t>, language: JvmLanguage) -> Node<'t> {
    // A tree with no error gives every `if` a condition.
    let condition = node
        .child_by_field_name("condition")
        .expect("an if has its condition");
    if language == JvmLanguage::Java {
        return first_named_child(condition).expect("parentheses hold an expression");
    }
    condition
}

/// The first named child that is not a comment: tree-sitter names comments
/// too, wherever they stand, and wrapping one in place of the expression it
/// precedes does not compile.
fn first_named_child(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.is_named() && !child.is_extra())
}

pub fn build_jvm_obligations(
    file: &str,
    source: &str,
    language: JvmLanguage,
    next_probe: &mut u64,
    next_decision: &mut u32,
) -> Result<JvmFileObligations, JvmInstrumenterError> {
    let tree = parse(source, language)?;
    Ok(build_jvm_obligations_in(
        &tree,
        file,
        source,
        language,
        next_probe,
        next_decision,
    ))
}

/// [`build_jvm_obligations`] for a file already parsed: a project's files
/// are parsed at once, and numbered one after another.
pub(crate) fn build_jvm_obligations_in(
    tree: &tree_sitter::Tree,
    file: &str,
    source: &str,
    language: JvmLanguage,
    next_probe: &mut u64,
    next_decision: &mut u32,
) -> JvmFileObligations {
    let decision_base = *next_decision;
    let names = match language {
        JvmLanguage::Java => Names::default(),
        JvmLanguage::Kotlin => Names::of(tree.root_node(), source),
    };
    let mut collector = Collector {
        names,
        file,
        source,
        language,
        next_probe,
        decision_base,
        edits: Vec::new(),
        points: Vec::new(),
        branches: Vec::new(),
        decisions: Vec::new(),
        probes: BTreeMap::new(),
        limitations: Vec::new(),
        widths: Vec::new(),
        point_spans: Vec::new(),
        branches_measured: crate::metric_selection::selected().branches
            || std::env::var("SUPERCOV_MUTANTS").is_ok_and(|value| value == "1"),
    };
    walk(&mut collector, tree.root_node());
    *next_decision += collector.widths.len() as u32;
    JvmFileObligations {
        manifest: CoverageManifest {
            metrics: None,
            decisions: collector.decisions,
            points: collector.points,
            branches: collector.branches,
            limitations: collector.limitations,
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        },
        probes: collector.probes,
        edits: collector.edits,
        decision_widths: collector.widths,
        point_spans: collector.point_spans,
    }
}

fn walk(collector: &mut Collector, node: Node) {
    let language = collector.language;
    match node.kind() {
        "method_declaration" | "constructor_declaration" | "function_declaration" => {
            let label = node
                .child_by_field_name("name")
                .map(|name| collector.source[name.byte_range()].to_owned());
            collector.add_point(node, PointKind::Function, label);
        }
        // `return x == 0 || y == 0;`, `boolean ok = a && b;`, `val ok = a &&
        // b`, a ternary's condition: `&&`/`||` used as a value is a decision,
        // since MC/DC asks it of every boolean expression of two or more
        // conditions. Only the outermost one, outside the conditions measured
        // above, and where its value need not stay a compile-time constant or
        // keep a pattern variable or a smart cast in scope.
        "binary_expression"
            if is_logical(node, collector.source)
                && !node
                    .parent()
                    .is_some_and(|parent| is_logical_operand_parent(parent, collector.source))
                && !in_measured_condition(node)
                && !in_constant_context(node, collector.source) =>
        {
            if narrows_a_type(node, collector) {
                let limitation = collector.limitation_id(node, "value-narrows-a-type");
                collector.limitations.push(serde_json::json!({
                    "id": limitation,
                    "kind": "value-narrows-a-type",
                    "file": collector.file,
                    "source": collector.text(node),
                    "line": collector.position(node).0,
                    "column": collector.position(node).1,
                    "reason": "the compiler reads an operand of this value to narrow a type in the operands after it, so observing them would stop the code compiling; it carries no condition vectors",
                }));
            } else if collector.branches_measured {
                let probes = collector.add_outcomes(node, node, "value");
                // `&&` or `||` has two operands, each a condition at least.
                let index = collector
                    .add_decision(node, "value", &probes)
                    .expect("a logical value has two conditions");
                wrap_decision(collector, node, &probes, index);
            }
        }
        "if_statement" | "if_expression" => {
            if_node(collector, node);
        }
        "while_statement" | "for_statement" | "do_statement" | "do_while_statement" => {
            match node.child_by_field_name("condition") {
                Some(condition) => {
                    let inner = if language == JvmLanguage::Java
                        && condition.kind() == "parenthesized_expression"
                    {
                        first_named_child(condition).unwrap_or(condition)
                    } else {
                        condition
                    };
                    // `while (true)` is not an ordinary condition. The Java
                    // compiler treats a constant one specially: it knows the
                    // loop never completes, so a method whose body is one
                    // needs no return after it. Wrapping the constant in a
                    // call makes it an ordinary boolean expression, the
                    // compiler decides the loop can exit, and the method stops
                    // compiling for want of a return it never needed.
                    //
                    // There is nothing to measure there either. A condition
                    // that can only go one way is an obligation no test could
                    // ever half-satisfy, so leaving it alone is the more
                    // accurate answer as well as the only compiling one.
                    if matches!(
                        collector.source[inner.byte_range()].trim(),
                        "true" | "false"
                    ) {
                        let (line, column) = collector.position(node);
                        let limitation =
                            collector.limitation_id(node, "loop-with-constant-condition");
                        collector.limitations.push(serde_json::json!({
                            "id": limitation,
                            "kind": "loop-with-constant-condition",
                            "file": collector.file,
                            "source": collector.text(node),
                            "line": line,
                            "column": column,
                            "reason": "a loop whose condition is a constant can only go one way, and wrapping it would change what the compiler knows about the code around it",
                        }));
                    } else if narrows_a_type(inner, collector) {
                        // A loop condition narrows types too. `while (node !=
                        // null)` is how a great deal of Kotlin walks a
                        // structure, and the body below it reads `node` as
                        // non-null. An `if` survives this because its arms can
                        // carry the probes instead; a loop has only the one
                        // arm, and no place to record the exit that a `break`
                        // would not also reach. So the condition is left
                        // exactly as written and the loop carries no branch
                        // obligation, rather than one no test could close.
                        let (line, column) = collector.position(node);
                        let limitation = collector.limitation_id(node, "condition-narrows-a-type");
                        collector.limitations.push(serde_json::json!({
                            "id": limitation,
                            "kind": "condition-narrows-a-type",
                            "file": collector.file,
                            "source": collector.text(node),
                            "line": line,
                            "column": column,
                            "reason": "the compiler reads this loop condition to narrow a type in the body below it, so observing its operands would stop the code compiling; the loop carries no branch obligation and its body is measured by its statements",
                        }));
                    } else if collector.branches_measured {
                        let probes = collector.add_outcomes(node, inner, "loop");
                        match collector.add_decision(inner, "loop", &probes) {
                            Some(index) => wrap_decision(collector, inner, &probes, index),
                            None => wrap_condition(collector, inner, &probes),
                        }
                    }
                }
                // Kotlin's `while` and `do`/`while` always hold a condition,
                // so this is its `for`.
                None if language == JvmLanguage::Kotlin
                    && record_loop_ran(collector, node, language) => {}
                None => {
                    let (line, column) = collector.position(node);
                    let limitation = collector.limitation_id(node, "loop-without-condition");
                    collector.limitations.push(serde_json::json!({
                        "id": limitation,
                        "kind": "loop-without-condition",
                        "file": collector.file,
                        "source": collector.text(node),
                        "line": line,
                        "column": column,
                        "reason": "a for-each or unconditional loop has no condition to observe, so no branch obligation is recorded for it",
                    }));
                }
            }
            collector.ensure_body(node);
        }
        "enhanced_for_statement" if record_loop_ran(collector, node, language) => {
            collector.ensure_body(node);
        }
        "enhanced_for_statement" => {
            let (line, column) = collector.position(node);
            let limitation = collector.limitation_id(node, "loop-without-condition");
            collector.limitations.push(serde_json::json!({
                "id": limitation,
                "kind": "loop-without-condition",
                "file": collector.file,
                "source": collector.text(node),
                "line": line,
                "column": column,
                "reason": "a for-each loop has no condition to observe, so no branch obligation is recorded for it",
            }));
            collector.ensure_body(node);
        }
        // What a contract holds is read by the compiler, and never runs.
        "call_expression" if is_opening_contract(node, collector.source, language) => return,
        // Its kind first: finding a node's parent searches from the root.
        _ if is_statement(node, collector.source, language)
            && in_statement_position(node, collector.source, language) =>
        {
            collector.add_point(node, PointKind::Statement, None);
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() {
            walk(collector, child);
        }
    }
}

/// An `if`'s branch, its condition's decision, and braces around its arms.
/// The grammar gives every `if` a condition.
fn if_node(collector: &mut Collector, node: Node) -> Option<()> {
    let language = collector.language;
    let condition = condition_of(node, language);
    let measured = collector.branches_measured;
    let narrows = narrows_a_type(condition, collector);
    let probes = if !measured {
        Vec::new()
    } else if narrows {
        // Recorded from its arms and declared no decision, so the branch is
        // the `if`'s own however many conditions it has.
        collector.add_branch(node, "if", &["true", "false"])
    } else {
        collector.add_outcomes(node, condition, "if")
    };
    // An arm written without braces has nowhere to record itself.
    let (consequence, alternative) = arms(node, language);
    // An `if` has its consequence at least.
    [consequence, alternative]
        .into_iter()
        .flatten()
        .for_each(|arm| collector.ensure_block(arm));
    if narrows {
        // For a single condition both arm probes say everything the
        // ordinary branch wrapper would. Only a compound expression
        // needs a vector to distinguish paths to the same arm.
        if measured {
            collector.record_arms(node, language, &probes);
            if !contains_logical(condition, collector.source) {
                return Some(());
            }
        }
        let limitation = collector.limitation_id(node, "condition-narrows-a-type");
        collector.limitations.push(serde_json::json!({
                "id": limitation,
                "kind": "condition-narrows-a-type",
                "file": collector.file,
                "source": collector.text(node),
                "line": collector.position(node).0,
                "column": collector.position(node).1,
                "reason": "the compiler reads this condition to narrow a type in the branch below it, so observing its operands would stop the code compiling; the branch is recorded from its arms and carries no condition vectors",
            }));
    } else if measured {
        match collector.add_decision(condition, "if", &probes) {
            Some(index) => wrap_decision(collector, condition, &probes, index),
            None => wrap_condition(collector, condition, &probes),
        }
    }
    Some(())
}

/// Wraps a branch's single condition in the call that records which way it
/// went.
fn wrap_condition(collector: &mut Collector, node: Node, probes: &[u64]) {
    let call = collector.recorder("b", kotlin_conditions::BRANCH);
    collector.wrap(node, 5, &format!("{call}({}, {}, ", probes[0], probes[1]));
}

/// Wraps a decision of several conditions in the call that records its
/// branch and closes its vector.
fn wrap_decision(
    collector: &mut Collector,
    node: Node,
    probes: &[u64],
    (index, chain): (usize, bool),
) {
    if chain {
        let wrapper = format!("{RUNTIME_CLASS}.bk((int) (");
        collector.edit(node.start_byte(), 5, wrapper);
        // After the last end, which ranks 21.
        collector.edit(node.end_byte(), 22, "))".to_owned());
        return;
    }
    let call = collector.recorder("bd", kotlin_conditions::DECISION);
    collector.wrap(
        node,
        5,
        &format!("{call}({}, {}, {index}, ", probes[0], probes[1]),
    );
}

/// Whether an expression assigns a variable where `&&`, `||` or `?:` decides
/// whether it does: `!(n > 1 && (x = n) > 2)`, not `(n = next()) > 0`, which
/// assigns whichever way it goes.
fn may_assign(node: Node, source: &str) -> bool {
    assigns(node)
        && (node.kind() == "ternary_expression" || is_logical(node, source) || {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .any(|child| may_assign(child, source))
        })
}

/// Whether an expression assigns a variable anywhere within it.
fn assigns(node: Node) -> bool {
    node.kind() == "assignment_expression" || {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).any(assigns)
    }
}

fn is_statement(node: Node, source: &str, language: JvmLanguage) -> bool {
    match language {
        JvmLanguage::Java => is_java_statement(node.kind()),
        JvmLanguage::Kotlin => is_kotlin_statement(node, source) || is_lambda_value(node),
    }
}

/// Look through negations and calls too. Their outer expression has
/// one result, but the arm cannot tell which operands ran inside it.
fn contains_logical(node: Node, source: &str) -> bool {
    is_logical(node, source)
        || node
            .named_children(&mut node.walk())
            .any(|child| contains_logical(child, source))
}

/// A Java or Kotlin `&&` or `||`.
fn is_logical(node: Node, source: &str) -> bool {
    node.kind() == "binary_expression"
        && node
            .child_by_field_name("operator")
            .is_some_and(|operator| matches!(&source[operator.byte_range()], "&&" | "||"))
}

/// Whether `parent` makes its child an operand of a larger `&&`/`||`: the
/// logical itself, or parentheses one stands in.
fn is_logical_operand_parent(parent: Node, source: &str) -> bool {
    is_logical(parent, source)
        || parent.kind() == "parenthesized_expression"
            && parent
                .parent()
                .is_some_and(|grand| is_logical(grand, source))
}

/// Whether `node` sits in the condition of an `if` or a loop, which is
/// measured there, before any lambda or class that starts code of its own.
fn in_measured_condition(node: Node) -> bool {
    // A node of a file is never its root: it has a parent.
    std::iter::successors(node.parent(), |parent| parent.parent())
        .find_map(|parent| {
            if matches!(
                parent.kind(),
                "lambda_expression"
                    | "class_body"
                    | "method_declaration"
                    | "constructor_declaration"
                    | "lambda_literal"
                    | "anonymous_function"
                    | "function_declaration"
            ) {
                return Some(false);
            }
            (matches!(
                parent.kind(),
                "if_statement"
                    | "while_statement"
                    | "for_statement"
                    | "do_statement"
                    | "if_expression"
                    | "do_while_statement"
            ) && parent
                .child_by_field_name("condition")
                .is_some_and(|condition| condition.byte_range().contains(&node.start_byte())))
            .then_some(true)
        })
        .unwrap_or(false)
}

/// Whether `node`'s value must stay a compile-time constant: in an annotation,
/// or initializing a `final` field another constant expression may read.
fn in_constant_context(node: Node, source: &str) -> bool {
    std::iter::successors(node.parent(), |parent| parent.parent())
        .find_map(|parent| match parent.kind() {
            "annotation"
            | "marker_annotation"
            | "element_value_pair"
            | "annotation_argument_list" => Some(true),
            "field_declaration" => Some(
                parent
                    .children(&mut parent.walk())
                    .find(|child| child.kind() == "modifiers")
                    .is_some_and(|modifiers| source[modifiers.byte_range()].contains("final")),
            ),
            // Kotlin's `const val`.
            "property_declaration" => Some(
                parent
                    .children(&mut parent.walk())
                    .find(|child| child.kind() == "modifiers")
                    .is_some_and(|modifiers| {
                        source[modifiers.byte_range()]
                            .split_whitespace()
                            .any(|word| word == "const")
                    }),
            ),
            "method_declaration"
            | "constructor_declaration"
            | "lambda_expression"
            | "function_declaration"
            | "lambda_literal"
            | "anonymous_function" => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// A for-each loop's outcomes are whether it ran at all, as every other
/// language records them: a flag the body sets, read after the loop. Only
/// where a declaration and a statement may stand beside the loop -- it is a
/// statement of a block, under its label if it has one -- and the body is a
/// block or one statement (a Kotlin loop: a block, unlabelled). Returns
/// whether the loop was instrumented; otherwise the caller records the
/// limitation as before.
fn record_loop_ran(collector: &mut Collector, node: Node, language: JvmLanguage) -> bool {
    let statement = node
        .parent()
        .filter(|parent| parent.kind() == "labeled_statement")
        .unwrap_or(node);
    if !in_statement_position(statement, collector.source, language) {
        return false;
    }
    let java = language == JvmLanguage::Java;
    // A label (`outer@ for`) and an annotated variable are both inside a
    // Kotlin loop, before its body.
    let text = collector.text(node);
    let head = text.split_once('{').map_or(text.as_str(), |(head, _)| head);
    if !java && head.contains('@') {
        return false;
    }
    // `for (x in xs);` has none.
    let Some(body) = loop_body(node) else {
        return false;
    };
    // Where the flag is set: just inside the body's brace, or before its one
    // statement, which `ensure_block` then braces.
    let (set_at, set_rank) = if body.kind() == "block" {
        (body.start_byte() + 1, 100)
    } else {
        (body.start_byte(), 80)
    };
    if !collector.branches_measured {
        return true;
    }
    let probes = collector.add_branch_named(
        node,
        "for",
        &[("zero", "zero iterations"), ("entered", "entered")],
    );
    let flag = format!("_scvRan{}", node.start_byte());
    // Java ends the store; Kotlin the `if` itself, which a body on the
    // loop's own line (`for (x in xs) { total += x }`) follows on that line.
    let (end, after) = if java { (";", "") } else { ("", ";") };
    collector.edit(
        annotated_start(statement, language),
        90,
        if java {
            format!("boolean {flag} = false; ")
        } else {
            format!("var {flag} = false; ")
        },
    );
    collector.edit(
        set_at,
        set_rank,
        format!(
            " if (!{flag}) {{ {flag} = true; {HITS}[{}] = 2{end} }}{after} ",
            probes[1]
        ),
    );
    collector.edit(
        statement.end_byte(),
        // After what closes the body, an unbraced `if`'s included
        // (`closing_rank`).
        200_000,
        format!("; if (!{flag}) {{ {HITS}[{}] = 2{end} }}", probes[0]),
    );
    true
}

/// A statement with the annotations it is written with: Kotlin's grammar
/// reads `@Suppress("X") g()` as an annotated expression, the call in it.
fn with_annotations(statement: Node) -> Node {
    let mut whole = statement;
    while let Some(parent) = whole
        .parent()
        .filter(|parent| parent.kind() == "annotated_expression")
    {
        whole = parent;
    }
    whole
}

/// Where a statement starts, with the annotations written before it:
/// `@OptIn(InternalApi::class)` on one line and `return name` on the next.
/// Where another function follows, Kotlin's grammar reads the arguments as an
/// expression the annotation is of, a statement by itself; what is written
/// between the two would be what the compiler takes the annotation for.
pub(crate) fn annotated_start(statement: Node, language: JvmLanguage) -> usize {
    if language == JvmLanguage::Java {
        return statement.start_byte();
    }
    let mut start = with_annotations(statement);
    while let Some(before) = start.prev_sibling().filter(|before| {
        let bare = before.kind() == "annotated_expression"
            && before
                .child(1)
                .is_some_and(|arguments| arguments.kind() == "parenthesized_expression");
        bare || before.is_extra()
    }) {
        start = before;
    }
    // A comment before the statement is not of it.
    while start.is_extra() {
        start = start.next_sibling().expect("the statement follows");
    }
    start.start_byte()
}

/// Whether a probe may be placed before this node.
///
/// Both languages have slots that hold a statement but are not statement
/// positions — a `for` loop's initialiser and update, a resource in
/// `try-with-resources`. A probe there does not compile. Everything that is
/// genuinely a statement is a child of a block or a switch group, so that is
/// the rule rather than a list of exceptions to remember.
///
/// A Kotlin lambda's statements are its own children. One that begins a line
/// is a statement; the rest of a lambda on one line (`{ it + 1 }`) is part
/// of the line it stands in, as Java's expression lambdas are.
fn in_statement_position(node: Node, source: &str, language: JvmLanguage) -> bool {
    with_annotations(node)
        .parent()
        .is_some_and(|parent| match parent.kind() {
            "block" | "statements" | "switch_block_statement_group" | "constructor_body" => true,
            "lambda_literal" => {
                let before = &source[..annotated_start(node, language)];
                let line = before.rsplit('\n').next().unwrap_or(before);
                line.trim().is_empty()
            }
            _ => false,
        })
}

/// Whether `node` is the last expression of a Kotlin lambda, its value: a
/// line of code there, whatever kind of expression it is.
fn is_lambda_value(node: Node) -> bool {
    let Some(lambda) = node
        .parent()
        .filter(|parent| parent.kind() == "lambda_literal")
    else {
        return false;
    };
    // Not a comment, a declaration of a function, or the parameters of an
    // empty lambda.
    let mut cursor = lambda.walk();
    let last = lambda
        .named_children(&mut cursor)
        .filter(|child| !child.is_extra())
        .last();
    last == Some(node)
        && !matches!(
            node.kind(),
            "lambda_parameters"
                | "function_declaration"
                | "class_declaration"
                | "annotated_expression"
        )
}

/// Whether `text` written after `before` would run into its last word:
/// `return(int) size` has no space after its keyword, and a call written there
/// needs one.
pub(crate) fn runs_together(before: &str, text: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    before.ends_with(word) && text.starts_with(word)
}

/// `edits`, with a space before what would run into the word it is written
/// after.
fn separated(source: &str, edits: &[GoEdit]) -> Vec<GoEdit> {
    let spaces = edits
        .iter()
        .filter(|edit| runs_together(&source[..edit.at], &edit.text))
        .map(|edit| GoEdit {
            at: edit.at,
            rank: i32::MIN,
            text: " ".to_owned(),
        });
    let mut separated = spaces.collect::<Vec<_>>();
    separated.dedup();
    separated.extend(edits.iter().cloned());
    separated
}

/// Apply edits right to left so earlier offsets stay valid.
pub fn rewrite(source: &str, edits: &[GoEdit]) -> String {
    crate::go_instrumenter::rewrite(source, &separated(source, edits))
}

/// `rewrite` without the position comments Go's rewrite leaves at each
/// edit, which Java and Kotlin do not read: a value probe keeps the operator
/// it stands for in a comment, and a comment placed inside it would end it.
pub fn rewrite_plain(source: &str, edits: &[GoEdit]) -> String {
    crate::go_instrumenter::place(source, &separated(source, edits), &[], |_| String::new())
}

#[cfg(test)]
mod kotlin_scanner_tests {
    use super::*;

    /// A name that starts with `import` after `return` is the value
    /// returned, not a new statement: the scanner checked the keyword
    /// without its word boundary, and `return importedType` lost its value.
    #[test]
    fn a_name_starting_with_import_continues_a_return() {
        let source = "fun f(importedType: Int): Int {\n  return importedType\n}\n";
        let tree = parse(source, JvmLanguage::Kotlin).unwrap();
        let block = tree
            .root_node()
            .named_child(0)
            .and_then(|function| {
                let mut cursor = function.walk();
                function
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "function_body")
            })
            .and_then(|body| body.named_child(0))
            .unwrap();
        assert_eq!(block.named_child_count(), 1, "{}", block.to_sexp());
        let returned = block.named_child(0).unwrap();
        assert_eq!(returned.kind(), "return_expression");
        assert_eq!(&source[returned.byte_range()], "return importedType");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field the coverage index stores for a limitation.
    ///
    /// A limitation missing one of these is written into a run that then
    /// cannot be opened at all -- `invalid coverage index: coverage
    /// limitation`, with no coverage report and nothing naming the file that
    /// caused it. These were writing `detail` where the index reads `reason`,
    /// and none of them wrote `source`, so any run that measured a for-each
    /// loop was unreadable.
    fn assert_indexable(limitations: &[serde_json::Value]) -> Vec<String> {
        assert!(!limitations.is_empty(), "nothing to check");
        for limitation in limitations {
            for field in ["id", "kind", "file", "source", "reason"] {
                assert!(
                    limitation.get(field).and_then(|v| v.as_str()).is_some(),
                    "a limitation needs a string {field}: {limitation}"
                );
            }
            for field in ["line", "column"] {
                assert!(
                    limitation.get(field).and_then(|v| v.as_u64()).is_some(),
                    "a limitation needs a number {field}: {limitation}"
                );
            }
        }
        let mut kinds = limitations
            .iter()
            .filter_map(|limitation| limitation["kind"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    /// A file that does not parse has to say where, or nobody can act on it.
    /// The message said "source does not parse" and left the reader to find
    /// it.
    #[test]
    fn a_file_that_does_not_parse_says_where() {
        const NESTED: &str = r#"package app

class Outer {
  public class Options(
    internal val strings: Array<out String>,
  ) {
    fun x( {
  }
}
"#;
        let message = parse(NESTED, JvmLanguage::Kotlin)
            .expect_err("does not parse")
            .to_string();
        // Where the parser gave up, and how far it gave up for -- a class it
        // could not read is not a one-line problem, and saying "line 3" alone
        // reads as though it were.
        assert!(message.contains("line 3"), "{message}");
        // The extent is tree-sitter's own account of how far it recovered, so
        // the test holds that a range is given rather than pinning its end.
        assert!(message.contains("through line "), "{message}");
        assert!(message.contains("class Outer"), "{message}");

        // An error inside an otherwise valid file is named where it is,
        // which is the case a reader meets most often.
        let local = "class A {\n    fun f(): Int {\n        return 1 )\n    }\n}\n";
        let message = parse(local, JvmLanguage::Kotlin)
            .expect_err("does not parse")
            .to_string();
        assert!(message.contains("line 3"), "{message}");
    }

    /// Kotlin the grammar Supercov started from could not read, each found in
    /// a real project (`scripts/kotlin-corpus.mjs` keeps the whole corpus): a
    /// file with any of it was left unmeasured.
    #[test]
    fn newer_and_rarer_kotlin_parses() {
        let sources = [
            "fun f(x: Any) = when (x) {\n    is String if x.isEmpty() -> 0\n    else -> 1\n}\n",
            "val s = $$\"price: $${amount} and $plain\"\n",
            "val a = \"\"\"file; k=\"v\"\"\"\"\"\n",
            "fun f() {\n    where?.let { println(it) }\n}\n",
            "fun f() = insert { } get Tasks.id\n",
            "context(scope: Scope, _: Logger)\nfun f() {}\nfun g(block: context(A, B) () -> Unit) {}\n",
            "typealias H<P> =\n    suspend context(PrincipalContext<P>)\n    RoutingContext.() -> Unit\n",
            "fun f() {\n    val lambda = suspend { 42 }\n}\n",
            "fun validate(v: suspend ApplicationCall.(C) -> Any?, w: suspend ((H) -> J?)) {}\n",
            "val list = flow.combineLatest(flow2, String?::plus)\n",
            "fun interface Handler {\n    fun handle(): Int\n}\nsealed interface Ref\n",
            "public actual open class Pool<T : Any>\nactual constructor(val capacity: Int)\nclass Config internal constructor() : Base()\n",
            "class A {\n    var y: Int\n        get() = 1\n        @Suppress(\"X\") // why\n        set(value) {\n            f = value\n        }\n    var z: Int = 0\n        @Deprecated(\n            \"(no)\",\n            level = DeprecationLevel.ERROR,\n        )\n        set(value) {\n            field = value\n        }\n}\n",
            "fun f() {\n    for (n in names) {\n        val k = n ?: D\n        set(k, scopesFor(k))\n    }\n    get()\n}\n",
            "fun f() {\n    when (e) {\n        \"d\" -> dynamic++\n    }\n    x.apply { open(c) }\n}\n",
            "enum class A {\n    enum,\n    value,\n}\n",
            "@file:JvmMultifileClass @file:JvmName(\"FlowKt\")\n\npackage a\n",
            "fun t() {\n    suspend fun a() {}\n    ::a.startCoroutine(c)\n}\n",
            "class Outer {\n    class B\n    @JvmOverloads\n    constructor(x: Int)\n}\n",
        ];
        for source in sources {
            if let Err(error) = parse(source, JvmLanguage::Kotlin) {
                panic!("{error}\n{source}");
            }
        }
    }

    /// square/moshi's JsonReader.kt: a nested class whose primary
    /// constructor is written on the line after its name, which
    /// tree-sitter-kotlin-ng 1.1.0 read as a secondary constructor of the
    /// enclosing class and the grammar built with upstream's scanner fixes
    /// reads as written. The file is measured, every statement on the line it
    /// is written on.
    #[test]
    fn a_primary_constructor_on_its_own_line_is_read_as_one() {
        let source = "package app\n\nabstract class Outer {\n  public abstract fun p()\n\n  public class Options\n  private constructor(\n    internal val strings: Array<out String>,\n  ) {\n    fun size(): Int {\n      return strings.size\n    }\n  }\n\n  class Bare\nconstructor(val n: Int) {\n    fun twice(): Int {\n      return n * 2\n    }\n  }\n\n  class Generic<T> internal @Inject\n    constructor(val t: T) {\n    fun get(): T {\n      return t\n    }\n  }\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "X.kt",
            source,
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .expect("moshi's shape parses");
        let lines = obligations
            .manifest
            .points
            .iter()
            .map(|point| (point.line, point.source.as_str()))
            .collect::<Vec<_>>();
        assert!(lines.contains(&(11, "return strings.size")), "{lines:?}");
        assert!(lines.contains(&(18, "return n * 2")), "{lines:?}");
        assert!(lines.contains(&(25, "return t")), "{lines:?}");
    }

    #[test]
    fn every_limitation_carries_what_the_index_stores() {
        const JAVA: &str = r#"class Every {
    int walk(java.util.List<Object> items) {
        int sum = 0;
        for (Object item : items) {
            if (item instanceof Integer value && value > 0) {
                sum += value;
            }
        }
        for (;;) {
            break;
        }
        while (true) {
            break;
        }
        return sum;
    }
}
"#;
        let (obligations, _) = java(JAVA);
        assert_eq!(
            assert_indexable(&obligations.manifest.limitations),
            [
                "condition-narrows-a-type",
                "loop-with-constant-condition",
                "loop-without-condition"
            ]
        );

        const KOTLIN: &str = r#"fun walk(items: List<Any>, head: Any?): Int {
    var sum = 0
    for (item in items) {
        if (item is Int) {
            sum += item
        }
    }
    var node = head
    while (node != null) {
        node = null
    }
    while (true) {
        break
    }
    each@ for (item in items) sum += 1
    return sum
}
"#;
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "Every.kt",
            KOTLIN,
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .expect("kotlin");
        assert_eq!(
            assert_indexable(&obligations.manifest.limitations),
            [
                "condition-narrows-a-type",
                "loop-with-constant-condition",
                "loop-without-condition"
            ]
        );
    }

    fn java(source: &str) -> (JvmFileObligations, String) {
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "X.java",
            source,
            JvmLanguage::Java,
            &mut next,
            &mut decisions,
        )
        .expect("java");
        let out = rewrite(source, &obligations.edits);
        parse(&out, JvmLanguage::Java)
            .unwrap_or_else(|error| panic!("rewritten Java does not parse: {error}\n{out}"));
        (obligations, out)
    }

    const SAMPLE: &str = r#"class Classify {
    String classify(int a, boolean b) {
        if (a > 10 && b) {
            return "big";
        }
        for (int i = 0; i < a; i++) {
            System.out.print(i);
        }
        return "small";
    }
}
"#;

    #[test]
    fn a_short_circuiting_operator_splits_a_decision_and_a_bitwise_one_does_not() {
        // `&` and `|` evaluate both operands always, so neither can
        // independently affect the outcome in the sense MC/DC means. Counting
        // them would put obligations in the denominator no test could satisfy.
        let (short_circuit, _) = java(SAMPLE);
        assert_eq!(
            short_circuit.manifest.decisions[0].conditions,
            ["a > 10", "b"]
        );

        let (bitwise, _) = java(
            "class X { boolean f(boolean a, boolean b) { if (a & b) { return true; } return false; } }",
        );
        assert!(
            bitwise.manifest.decisions.is_empty(),
            "{:?}",
            bitwise.manifest.decisions
        );
    }

    #[test]
    fn an_arm_written_without_braces_gets_them() {
        // `if (x) return;` has no block, so a probe before the statement would
        // sit outside the `if`: it would run unconditionally while the return
        // stayed guarded, and the report would claim the arm was taken.
        let (_, out) = java("class X { int f(int a) { if (a > 1) return 1; else return 2; } }");
        assert!(out.contains("{ "), "{out}");
        let guarded = out.find("return 1").expect("consequence");
        let opened = out[..guarded].rfind('{').expect("a brace before it");
        let probe = out[..guarded].rfind("HITS[").expect("a probe before it");
        assert!(
            opened < probe,
            "the probe must be inside the braces:\n{out}"
        );
    }

    /// Shapes probes go around in Java and Kotlin: each instruments, and
    /// what comes out still parses.
    #[test]
    fn every_jvm_shape_still_parses_once_probed() {
        for source in [
            "class A { int f(int a, boolean b) { while (a > 0) a--; do a++; while (a < 3 && b); for (int i = 0; i < a; i++) { if (i == 2) continue; if (i > 5) break; } if ((a > 1)) { return a; } return b ? 1 : 2; } }",
            "class B { @SuppressWarnings(value = \"x\") int g(Object o) { switch (o.hashCode()) { case 1: return 1; default: break; } label: for (;;) { break label; } return o instanceof String s && !s.isEmpty() ? 1 : 0; } }",
            "class C { boolean h(int a, int b) { boolean c = (a & b) == 0 | a > b; return c || (a > 0 && b > 0); } }",
            // For-each loops: labelled, without braces, and as an arm.
            "class D { void f(int[] xs, boolean a) { outer: for (int x : xs) { if (x > 1) break outer; } for (int x : xs) g(x); if (a) for (int x : xs) { g(x); } } void g(int x) {} }",
        ] {
            java(source);
        }
        for source in [
            "package k\n\nclass Box @Inject internal constructor(val n: Int) {\n    fun f(x: Any?): Int {\n        if (x is String && x.isNotEmpty()) return 1\n        if (x == null || (x as? String).isNullOrEmpty()) return 2\n        for (i in 0 until n) {\n            if (i == 3) continue\n            if (i > 5) break\n        }\n        while (n > 9) return 3\n        do { } while (n < 0)\n        return when {\n            n > 1 && n < 5 -> 4\n            else -> 5\n        }\n    }\n}\n",
            "package k\n\nclass Loops {\n    fun f(xs: List<Int>, s: String?, a: Boolean) {\n        outer@ for (x in xs) {\n            for (y in xs) {\n                if (y > x) continue@outer\n            }\n        }\n        for (x in xs) println(x)\n        if (a) for (x in xs) { println(x) }\n        for (@Suppress(\"UNUSED\") x in xs) { }\n        if (s.isNullOrBlank() || !s.isNullOrEmpty()) println(s)\n    }\n}\n",
            "package k\n\nannotation class Marker(val on: Boolean)\n\nclass Gated {\n    @Marker(on = 1 > 0)\n    fun g(a: Boolean, b: Boolean): Boolean {\n        val c = if (a) b else !b\n        return c && (a || b)\n    }\n}\n",
        ] {
            let mut next = 0;
            let mut decisions = 0;
            let obligations = build_jvm_obligations(
                "K.kt",
                source,
                JvmLanguage::Kotlin,
                &mut next,
                &mut decisions,
            )
            .unwrap_or_else(|error| panic!("{error}\n{source}"));
            let out = rewrite(source, &obligations.edits);
            parse(&out, JvmLanguage::Kotlin)
                .unwrap_or_else(|error| panic!("rewritten Kotlin does not parse: {error}\n{out}"));
        }
    }

    #[test]
    fn a_probe_never_lands_where_java_forbids_a_statement() {
        // A `for` loop's initialiser and update hold statements but are not
        // statement positions, and try-with-resources holds declarations.
        let (_, out) = java(
            "import java.io.*;\nclass X { void f(int a) throws Exception { for (int i = 0; i < a; i++) { g(); } try (Reader r = open()) { g(); } } void g() {} Reader open() { return null; } }",
        );
        assert!(
            !out.contains("for (com.supercorp"),
            "probe in a for initialiser:\n{out}"
        );
        assert!(
            !out.contains("try (com.supercorp"),
            "probe in a resource:\n{out}"
        );
    }

    #[test]
    fn a_for_each_loop_records_whether_it_ran() {
        // Its outcomes are whether it ran at all, as in every other language;
        // a loop that is not a statement of a block cannot hold the flag and
        // stays a limitation.
        let (obligations, _) = java(
            "class X { void f(int[] xs) { for (int x : xs) { g(x); } if (xs.length > 0) for (int x : xs) g(x); } void g(int x) {} }",
        );
        let loops = obligations
            .manifest
            .branches
            .iter()
            .filter(|b| b.kind == "for")
            .collect::<Vec<_>>();
        assert_eq!(loops.len(), 1, "{:?}", obligations.manifest.branches);
        assert_eq!(
            loops[0]
                .alternatives
                .iter()
                .map(|a| a.label.as_str())
                .collect::<Vec<_>>(),
            ["zero iterations", "entered"]
        );
        assert_eq!(obligations.manifest.limitations.len(), 1);
        assert_eq!(
            obligations.manifest.limitations[0]["kind"],
            "loop-without-condition"
        );
    }

    #[test]
    fn a_java_logical_value_is_a_decision_and_a_constant_stays_one() {
        // `return a && b;` is a decision as JavaScript measures it; a final
        // field and an annotation keep their compile-time constants.
        let (obligations, _) = java(
            "class X { static final boolean ON = true && false; @SuppressWarnings(\"x\") boolean f(int a, int b) { boolean c = a > 0 || b > 0; return c && a < b; } }",
        );
        let values = obligations
            .manifest
            .decisions
            .iter()
            .filter(|d| d.kind == "value")
            .map(|d| d.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(values, ["a > 0 || b > 0", "c && a < b"]);
    }

    /// A decision whose every condition is reached by one path is written as
    /// conditionals ending in its vectors (`bk`), with the bits `c` and `bd`
    /// would set; one where a condition follows two paths keeps `c` and `bd`.
    #[test]
    fn a_path_decision_passes_its_vector_as_a_constant() {
        let decisions = [
            ("x > 0 && y > 0 && s.isEmpty()", true),
            ("x < 10 || (y < 3)", true),
            ("(x == 1 && (y == 2 || y == 3))", true),
            ("x == -y || x != y && a[0] < a[1]", true),
            ("s == null || (x > 0 ? !s.isEmpty() : !a.equals(s))", true),
            ("(x > 1 || y > 1) && s.isEmpty()", false),
            ("(x > 2 && y > 2) && s.isEmpty()", false),
            ("x > 3 && (y > 3 || x < y) && s.isEmpty()", false),
            ("x > 4 && y > 4 || s.isEmpty()", false),
        ];
        let body = decisions
            .iter()
            .map(|(decision, _)| format!("if ({decision}) {{ x++; }}"))
            .collect::<String>();
        let (_, out) = java(&format!(
            "class X {{ void f(int x, int y, int n, String s, int[] a) {{ {body} }} }}"
        ));
        let calls = out
            .match_indices(&format!("{RUNTIME_CLASS}.b"))
            .map(|(at, _)| &out[at + RUNTIME_CLASS.len() + 1..at + RUNTIME_CLASS.len() + 3])
            .collect::<Vec<_>>();
        let expected = decisions
            .iter()
            .map(|(_, path)| if *path { "bk" } else { "bd" })
            .collect::<Vec<_>>();
        assert_eq!(calls, expected, "{out}");
        // Past 24 conditions `bd` records no vector, so neither does a path.
        let wide = (0..25)
            .map(|i| format!("x > {i}"))
            .collect::<Vec<_>>()
            .join(" && ");
        let (_, wide) = java(&format!(
            "class X {{ void f(int x) {{ if ({wide}) {{ x++; }} }} }}"
        ));
        assert!(!wide.contains(".bk("), "{wide}");
        // Java reads `&&` to learn what is assigned when it holds.
        let (_, assigning) =
            java("class X { void f(int x, int y, int n) { if ((n = x) > 5 && y > n) { x++; } } }");
        assert!(!assigning.contains(".bk("), "{assigning}");
        let source = "class X { boolean f(int x, int y) { return x == 1 && (y == 2 || y == 3); } }";
        let (obligations, _) = java(source);
        let plain = rewrite_plain(source, &obligations.edits);
        let ends = obligations
            .probes
            .values()
            .filter_map(|probe| match probe.target {
                GoProbeTarget::End { vector, .. } => Some((probe.id, vector)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let vectors = ends.iter().map(|(_, vector)| *vector).collect::<Vec<_>>();
        assert_eq!(
            vectors,
            [0x1, 0x1_0000_0300_0003, 0x100_0007, 0x1_0000_0500_0007]
        );
        assert!(
            plain.contains(&format!(
                "x == 1 ? {RUNTIME_CLASS}.path(\"&&\", (int) ( (y == 2 ? {} : {RUNTIME_CLASS}.path(\"||\", (int) ( y == 3 ? {} : {}))))) : {}",
                ends[1].0 * 2 + 1,
                ends[3].0 * 2 + 1,
                ends[2].0 * 2,
                ends[0].0 * 2
            )),
            "{plain}"
        );
    }

    #[test]
    fn kotlin_shares_the_model_and_differs_where_it_must() {
        // Kotlin's `if` is an expression and its condition is not
        // parenthesised, so the wrapper has to find a different child.
        let source = "fun f(a: Int, b: Boolean): String {\n    if (a > 10 && b) {\n        return \"big\"\n    }\n    return \"small\"\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "X.kt",
            source,
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .expect("kotlin");
        assert_eq!(
            obligations.manifest.decisions[0].conditions,
            ["a > 10", "b"]
        );
        let out = rewrite(source, &obligations.edits);
        parse(&out, JvmLanguage::Kotlin)
            .unwrap_or_else(|error| panic!("rewritten Kotlin does not parse: {error}\n{out}"));
        assert!(
            out.contains(&format!("{}(2, 3, 0, ", kotlin_conditions::DECISION)),
            "{out}"
        );
        for index in 0..2 {
            let condition = format!("{}(0, {index}, ", kotlin_conditions::CONDITION);
            assert!(out.contains(&condition), "{out}");
        }
    }

    /// Kotlin written on one line -- a class body, two members, two classes
    /// -- and identifiers that start with a keyword are instrumented like
    /// any other: the grammar's scanner once read them as errors, and the
    /// file went unmeasured.
    #[test]
    fn one_line_kotlin_bodies_are_instrumented_and_still_parse() {
        for source in [
            "class C { val x = 1 }\n",
            "class C { fun f(a: Boolean) = if (a) 1 else 2 }\n",
            "class A { fun m(): Int = 1 }\nclass B { fun n(b: Boolean): Int = if (b) 2 else 3 }\n",
            "class C { fun a(x: Boolean) { if (x) println(1) } fun b() {} }\n",
            "object O { val v = 1 }\ninterface I { fun i(): Int }\n",
            "fun f(in1: Int): Int {\n    var set_value = in1\n    set_value = set_value + 1\n    return set_value\n}\n",
        ] {
            let mut next = 0;
            let mut decisions = 0;
            let obligations = build_jvm_obligations(
                "X.kt",
                source,
                JvmLanguage::Kotlin,
                &mut next,
                &mut decisions,
            )
            .unwrap_or_else(|error| panic!("{error}\n{source}"));
            let out = rewrite(source, &obligations.edits);
            parse(&out, JvmLanguage::Kotlin)
                .unwrap_or_else(|error| panic!("rewritten Kotlin does not parse: {error}\n{out}"));
            if source.contains("if (") {
                assert!(!obligations.manifest.branches.is_empty(), "{source}");
            }
        }
    }

    /// A file that ends inside an annotation is refused or read, never
    /// parsed forever: the scanner once looped at the end of the input.
    #[test]
    fn kotlin_cut_off_inside_an_annotation_ends() {
        for source in ["class C @Foo", "fun f() {}\n@get", "class C(@Bar"] {
            let (sent, received) = std::sync::mpsc::channel();
            let text = source.to_owned();
            crate::threads::background(move || {
                let _ = sent.send(parse(&text, JvmLanguage::Kotlin).is_ok());
            });
            assert!(
                received
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .is_ok(),
                "parsing {source:?} did not end"
            );
        }
    }

    #[test]
    fn decisions_are_numbered_across_the_project_not_within_a_file() {
        // The runtime holds one decision-state array for the whole run, so an
        // index meaning "the first decision in this file" would land on every
        // other file's first decision: two classes would share condition
        // state, and the vectors both produced would describe neither.
        let mut next = 0;
        let mut decisions = 0;
        let java = build_jvm_obligations(
            "A.java",
            "class A { static boolean f(boolean x, boolean y) { if (x && y) { return true; } return false; } }",
            JvmLanguage::Java,
            &mut next,
            &mut decisions,
        )
        .unwrap();
        let kotlin = build_jvm_obligations(
            "B.kt",
            "fun g(x: Boolean, y: Boolean): Boolean {\n    if (x || y) {\n        return true\n    }\n    return false\n}\n",
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .unwrap();

        let referenced = |obligations: &JvmFileObligations| {
            obligations
                .edits
                .iter()
                .filter_map(|edit| {
                    let call = format!("{}(", kotlin_conditions::CONDITION);
                    let at = edit.text.find(&call)?;
                    edit.text[at + call.len()..]
                        .split(',')
                        .next()?
                        .trim()
                        .parse::<u32>()
                        .ok()
                })
                .chain(
                    obligations
                        .probes
                        .values()
                        .filter_map(|probe| match probe.target {
                            GoProbeTarget::End { decision, .. } => Some(decision),
                            _ => None,
                        }),
                )
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(referenced(&java), [0].into());
        assert_eq!(referenced(&kotlin), [1].into());
        assert_eq!(decisions, 2, "the project numbered two decisions in all");
        assert_eq!(java.decision_widths, [2]);
        assert_eq!(kotlin.decision_widths, [2]);
    }

    #[test]
    fn kotlin_statements_are_the_kinds_the_grammar_produces() {
        // Everything in Kotlin is an expression, so the grammar's names are
        // not the language's vocabulary: a `return` is a return_expression,
        // a `y--` is a unary_expression, and `break` and `continue` get no
        // kind of their own at all and arrive as identifiers. A list written
        // from the language reference misses all of them, and a function of
        // nothing but returns measures as having no statements.
        let source = "fun f(xs: List<Int>, a: Int): Int {\n    var y = a\n    y = y + 1\n    y--\n    for (i in xs) {\n        if (i == 1) { continue }\n        if (i == 2) { break }\n    }\n    try { println(y) } catch (e: Exception) { throw e }\n    return y\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "f.kt",
            source,
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .expect("obligations");

        // The rewritten source still parses, which is what says the probes
        // went somewhere Kotlin accepts.
        let rewritten = rewrite(source, &obligations.edits);
        parse(&rewritten, JvmLanguage::Kotlin)
            .unwrap_or_else(|error| panic!("{error}\n{rewritten}"));

        let lines = obligations
            .manifest
            .points
            .iter()
            .map(|point| point.line)
            .collect::<std::collections::BTreeSet<_>>();
        // A loop is a branch rather than a point, in both languages: what
        // matters about it is which way it went, and its body's statements
        // are measured on their own.
        for (line, what) in [
            (1, "the function itself"),
            (2, "var y = a"),
            (3, "y = y + 1"),
            (4, "y--"),
            (6, "if/continue"),
            (7, "if/break"),
            (9, "try/throw"),
            (10, "return"),
        ] {
            assert!(
                lines.contains(&line),
                "{what} on line {line} is unmeasured: {lines:?}"
            );
        }
    }

    #[test]
    fn a_loop_on_a_constant_keeps_what_the_compiler_knows() {
        // `while (true)` is how Java writes a loop that never completes, and
        // the compiler treats the constant specially: a method whose body is
        // one needs no return after it. Wrapping the constant in a call makes
        // it an ordinary boolean expression, the compiler decides the loop can
        // exit, and the method stops compiling for want of a return it never
        // needed. There is nothing to measure there in any case.
        let source = "class X {\n  String f() {\n    while (true) {\n      if (g()) { return \"a\"; }\n    }\n  }\n  boolean g() { return true; }\n}";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "X.java",
            source,
            JvmLanguage::Java,
            &mut next,
            &mut decisions,
        )
        .expect("obligations");
        let rewritten = rewrite(source, &obligations.edits);
        assert!(
            rewritten.contains("while (true)"),
            "the constant must survive untouched:\n{rewritten}"
        );
        // The `if` beside it is still measured, so this is a narrow exception
        // rather than a loop nobody looks at.
        assert!(
            obligations
                .manifest
                .branches
                .iter()
                .any(|branch| branch.kind == "if"),
            "{:?}",
            obligations.manifest.branches
        );
        assert!(
            !obligations
                .manifest
                .branches
                .iter()
                .any(|branch| branch.kind == "loop"),
            "a condition that can only go one way is not an obligation: {:?}",
            obligations.manifest.branches
        );
        assert!(
            obligations
                .manifest
                .limitations
                .iter()
                .any(|limitation| limitation["kind"] == "loop-with-constant-condition"),
            "{:?}",
            obligations.manifest.limitations
        );
    }

    fn kotlin(source: &str) -> (JvmFileObligations, String) {
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_jvm_obligations(
            "K.kt",
            source,
            JvmLanguage::Kotlin,
            &mut next,
            &mut decisions,
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
        let out = rewrite(source, &obligations.edits);
        parse(&out, JvmLanguage::Kotlin)
            .unwrap_or_else(|error| panic!("rewritten Kotlin does not parse: {error}\n{out}"));
        (obligations, out)
    }

    #[test]
    fn kotlin_passes_the_slot_of_each_statement_to_the_runtime() {
        let source = "fun f(n: Int): Int {\n    val next = n + 1\n    return next\n}\n";
        let (obligations, _) = kotlin(source);
        let plain = rewrite_plain(source, &obligations.edits);
        assert_eq!(obligations.probes.len(), 3);
        let mut expected = source.to_owned();
        for probe in obligations.probes.values().rev() {
            expected.insert_str(probe.at, &format!("{RUNTIME_CLASS}.hit({}); ", probe.id));
        }
        assert_eq!(plain, expected);
    }

    #[test]
    fn a_kotlin_for_loop_records_whether_it_ran() {
        // The grammar puts a braced body straight under the loop. Looked for
        // one level further down, it was never found, and every Kotlin `for`
        // was a limitation instead of its two outcomes.
        let source = "fun f(xs: List<Int>): Int {\n    var n = 0\n    for (x in xs) {\n        n += x\n    }\n    outer@ for (x in xs) {\n        n += x\n    }\n    for (x in xs) n += x\n    return n\n}\n";
        let (obligations, out) = kotlin(source);
        let loops = obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "for")
            .map(|branch| branch.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(loops, ["for (x in xs) {", "for (x in xs) n += x"]);
        assert!(
            out.contains("var _scvRan46 = false; /*line :3:5*/for (x in xs) { if (!_scvRan46)"),
            "{out}"
        );
        // A labelled loop has nowhere for the flag.
        assert_eq!(obligations.manifest.limitations.len(), 1);
    }

    /// A compound condition's branch is its decision's outcome, with the
    /// condition's whole text however many lines it takes; a single condition
    /// is no decision, and its branch is the statement's. So is the branch of
    /// an `if` that narrows a type, which is recorded from its arms: however
    /// many conditions it has, it declares no decision.
    #[test]
    fn a_compound_condition_s_branch_is_its_decision_s_outcome() {
        use crate::go_instrumenter::tests::branches_and_whose;
        let (java, _) = java(
            "class X {\n    boolean f(boolean a, boolean b, int n, Object o) {\n        if (a\n                && (b || n > 1)) {\n            n++;\n        }\n        while (n > 0 && b) {\n            n--;\n        }\n        do {\n            n++;\n        } while (n < 5 || n == 7);\n        if (a) {\n            n++;\n        }\n        while (n < 9) {\n            n++;\n        }\n        if (o instanceof String s && !s.isEmpty()) {\n            n++;\n        }\n        return a\n            || b;\n    }\n}\n",
        );
        assert_eq!(
            branches_and_whose(&java.manifest),
            [
                ("if 3:13 a\n                && (b || n > 1)", true),
                ("loop 7:16 n > 0 && b", true),
                ("loop 12:18 n < 5 || n == 7", true),
                ("if 13:9 if (a) {", false),
                ("loop 16:9 while (n < 9) {", false),
                (
                    "if 19:9 if (o instanceof String s && !s.isEmpty()) {",
                    false
                ),
                ("value 22:16 a\n            || b", true),
            ]
            .map(|(branch, outcome)| (branch.to_owned(), outcome))
        );
        // A statement is still named by its first line.
        assert!(
            java.manifest
                .points
                .iter()
                .any(|point| point.line == 22 && point.source == "return a"),
            "{:?}",
            java.manifest.points
        );
        let (kotlin, _) = kotlin(
            "fun f(a: Boolean, b: Boolean, m: Int, o: Any): Boolean {\n    var n = m\n    if (a &&\n        (b || n > 1)) {\n        n++\n    }\n    while (n > 0 && b) {\n        n--\n    }\n    if (a) {\n        n++\n    }\n    while (n < 9) {\n        n++\n    }\n    if (o is String && o.isNotEmpty()) {\n        n++\n    }\n    return a ||\n        b\n}\n",
        );
        assert_eq!(
            branches_and_whose(&kotlin.manifest),
            [
                ("if 3:9 a &&\n        (b || n > 1)", true),
                ("loop 7:12 n > 0 && b", true),
                ("if 10:5 if (a) {", false),
                ("loop 13:5 while (n < 9) {", false),
                ("if 16:5 if (o is String && o.isNotEmpty()) {", false),
                ("value 19:12 a ||\n        b", true),
            ]
            .map(|(branch, outcome)| (branch.to_owned(), outcome))
        );
    }

    #[test]
    fn a_logical_value_is_one_decision_wherever_it_stands() {
        // In a static initializer, and in an `if`'s body; the `&&` inside a
        // measured condition's `||` is a condition of that one.
        let (obligations, _) = java(
            "class X { static boolean S; static { S = a() && b() || a(); } boolean f(boolean a, boolean b, boolean c) { if (a && b || c) { boolean d = a && c; return d; } return false; } static boolean a() { return true; } static boolean b() { return false; } }",
        );
        let decisions = obligations
            .manifest
            .decisions
            .iter()
            .map(|d| (d.kind.as_str(), d.source.as_str(), d.conditions.len()))
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            [
                ("value", "a() && b() || a()", 3),
                ("if", "a && b || c", 3),
                ("value", "a && c", 2),
            ]
        );
        // A Kotlin call that implies no smart cast is a condition like any.
        let (obligations, _) = kotlin(
            "fun f(xs: List<Int>, a: Boolean) {\n    if (xs.isEmpty() && a) {\n        println(1)\n    }\n}\n",
        );
        assert_eq!(
            obligations.manifest.decisions[0].conditions,
            ["xs.isEmpty()", "a"]
        );
        assert!(obligations.manifest.limitations.is_empty());
    }

    /// Stands in for the runtime: every probe passes its value through.
    const STUB_RUNTIME: &str = "package com.supercorp.supercov;\npublic final class Supercov {\n  public static int[] HITS = new int[256];\n  public static long prefix(int id) { return 0L; }\n  public static boolean c(int id, int index, long prefix, boolean value) { return value; }\n  public static boolean b(int whenTrue, int whenFalse, boolean value) { return value; }\n  public static boolean bd(int whenTrue, int whenFalse, int id, boolean value) { return value; }\n  public static boolean bk(int end) { return (end & 1) != 0; }\n  public static int path(String operator, int end) { return end; }\n}\n";

    /// What class `X`, compiled with the stub runtime, prints.
    fn java_prints(root: &std::path::Path, source: &str) -> String {
        let sources = root.join("src");
        let classes = root.join("classes");
        std::fs::create_dir_all(sources.join("com/supercorp/supercov")).unwrap();
        std::fs::write(
            sources.join("com/supercorp/supercov/Supercov.java"),
            STUB_RUNTIME,
        )
        .unwrap();
        std::fs::write(sources.join("X.java"), source).unwrap();
        let compiled = std::process::Command::new("javac")
            .arg("-d")
            .arg(&classes)
            .arg(sources.join("X.java"))
            .arg(sources.join("com/supercorp/supercov/Supercov.java"))
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}\n{source}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let ran = std::process::Command::new("java")
            .arg("-cp")
            .arg(&classes)
            .arg("X")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{source}");
        String::from_utf8(ran.stdout).unwrap()
    }

    /// The probed class prints what the original printed.
    fn java_runs_alike(source: &str) -> (JvmFileObligations, String) {
        let (obligations, probed) = java(source);
        let root = std::env::temp_dir().join(format!(
            "supercov-jvm-instrumenter-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let original = java_prints(&root.join("original"), source);
        let printed = java_prints(&root.join("probed"), &probed);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(printed, original, "{probed}");
        (obligations, probed)
    }

    /// A path decision evaluates the conditions the original would, in its
    /// order, and comes out the same: each condition logs as it runs.
    #[test]
    fn a_path_decision_runs_as_written() {
        java_runs_alike(
            "class X {\n  static StringBuilder log = new StringBuilder();\n  static boolean t(String name, boolean value) { log.append(name); return value; }\n  static void f(boolean a, boolean b, boolean c, Integer d) {\n    if (t(\"a\", a) && t(\"b\", b) && t(\"c\", c)) log.append('+');\n    boolean v = t(\"a\", a) || t(\"b\", b) && t(\"c\", c);\n    log.append(v);\n    while (t(\"a\", a) && (t(\"b\", b) || t(\"c\", c)) && d < 3) { d++; }\n    if (d == null || (a ? !t(\"b\", b) : !t(\"c\", c))) log.append('!');\n    log.append(';');\n  }\n  public static void main(String[] args) {\n    for (int i = 0; i < 8; i++) f((i & 1) != 0, (i & 2) != 0, (i & 4) != 0, i);\n    System.out.println(log);\n  }\n}\n",
        );
    }

    /// The widest path decision compiles as the narrowest does: `javac` took
    /// twice as long for each condition more, and never finished commons-csv,
    /// whose `equals` compares its fields in one.
    #[test]
    fn a_wide_path_decision_compiles() {
        let conditions = |operator: &str| {
            (0..CHAIN_WIDTH)
                .map(|bit| format!("(n >> {bit} & 1) == 1"))
                .collect::<Vec<_>>()
                .join(operator)
        };
        java_runs_alike(&format!(
            "class X {{\n  static boolean all(int n) {{ return {}; }}\n  static boolean any(int n) {{ return {}; }}\n  public static void main(String[] args) {{\n    for (int n : new int[] {{0, 1, 5, 1 << 23, (1 << 24) - 1}}) System.out.println(all(n) + \" \" + any(n));\n  }}\n}}\n",
            conditions(" && "),
            conditions(" || "),
        ));
    }

    /// A comment opening a condition is no operand: wrapped in its place,
    /// the probe closed before the condition began and the class no longer
    /// compiled.
    #[test]
    fn a_comment_opening_a_condition_stays_where_it_was_written() {
        let (obligations, probed) = java_runs_alike(
            "class X {\n  static int f(boolean a, boolean b, int n) {\n    int total = 0;\n    if (/* both */ a && b) total += 1;\n    if ((/* either */ a) || b) total += 10;\n    while (/* count */ n > 0) { total += 100; n--; }\n    return total;\n  }\n  public static void main(String[] args) {\n    System.out.println(f(true, true, 2) + \" \" + f(false, true, 0) + \" \" + f(false, false, 1));\n  }\n}\n",
        );
        assert!(probed.contains("(/* both */ com.supercorp"), "{probed}");
        let conditions = obligations
            .manifest
            .decisions
            .iter()
            .map(|decision| decision.conditions.clone())
            .collect::<Vec<_>>();
        assert_eq!(conditions, [["a", "b"], ["a", "b"]]);
        // A Kotlin arm may follow a comment, and so may a contract.
        let (_, probed) = kotlin(
            "fun f(a: Boolean) { if (a) /* yes */ g() else h() }\nfun g() {}\nfun h() {}\nfun k(a: Any?): Int {\n  // first\n  contract { returns() implies (a != null) }\n  return 1\n}\n",
        );
        assert!(probed.contains("/* yes */ { com.supercorp"), "{probed}");
        assert!(probed.contains("// first\n  contract {"), "{probed}");
    }

    /// The arms were left unwalked when the condition narrowed a type: the
    /// statements and decisions inside them were not measured at all.
    #[test]
    fn an_else_if_that_narrows_a_type_and_has_no_else_still_compiles() {
        // Ametys: `if (n instanceof Form f) {...} else if (n instanceof Page p) {...}`
        // and nothing after. The inner `if` adds an `else` to record being
        // false, and it has to land inside the braces around the `else if`.
        let (_, probed) = java_runs_alike(
            "class X {\n  static String f(Object o) {\n    String out = \"none\";\n    if (o instanceof Integer i) {\n      out = \"int \" + i;\n    }\n    else if (o instanceof String s) \n    {\n      out = \"string \" + s;\n    }\n    return out;\n  }\n  public static void main(String[] args) {\n    System.out.println(f(1) + \" \" + f(\"a\") + \" \" + f(2.0));\n  }\n}\n",
        );
        assert!(!probed.contains("} } else"), "{probed}");
    }

    #[test]
    fn nested_unbraced_ifs_that_narrow_a_type_still_compile() {
        // Both ifs add an else to record being false, and the outer one also
        // braces the inner, all at one offset: each else belongs to its own if.
        let (_, probed) = java_runs_alike(
            "class X {\n  static String f(Object o) {\n    String out = \"none\";\n    if (o instanceof CharSequence s) if (s.length() > 0 && o instanceof String t) out = \"string \" + t;\n    return out;\n  }\n  public static void main(String[] args) {\n    System.out.println(f(\"a\") + \" \" + f(\"\") + \" \" + f(new StringBuilder(\"b\")) + \" \" + f(1));\n  }\n}\n",
        );
        // The inner else closes inside the braces around the inner if, and
        // the outer else follows them.
        let inner_else = probed.find("} else {").expect("the inner if's else");
        let outer_else = probed.rfind("} else {").expect("the outer if's else");
        assert!(inner_else < outer_else, "{probed}");
        assert!(probed[inner_else..=outer_else].contains("} }"), "{probed}");
    }

    #[test]
    fn only_a_compound_guard_needs_more_than_its_two_arms() {
        for (obligations, _) in [
            java(
                "class X { int f(Object o) { if (o instanceof String s) return s.length(); return 0; } }",
            ),
            kotlin("fun f(o: Any): Int { if (o is String) return o.length; return 0 }"),
            kotlin("fun f(s: String?): Int { if (s != null) return s.length; return 0 }"),
        ] {
            assert!(obligations.manifest.limitations.is_empty());
            assert!(obligations.manifest.decisions.is_empty());
            assert_eq!(obligations.manifest.branches.len(), 1);
            assert_eq!(obligations.manifest.branches[0].alternatives.len(), 2);
        }
        for (obligations, _) in [
            java(
                "class X { boolean f(Object o) { if (!(o instanceof String s && s.isEmpty())) return false; return true; } }",
            ),
            kotlin(
                "fun f(s: String?): Boolean { if (s != null && s.isEmpty()) return true; return false }",
            ),
        ] {
            assert_eq!(
                obligations.manifest.limitations[0]["kind"],
                "condition-narrows-a-type"
            );
        }
    }

    #[test]
    fn the_arms_of_a_condition_that_narrows_a_type_are_measured() {
        let (obligations, probed) = java_runs_alike(
            "class X {\n  static int f(Object o) {\n    if (o instanceof String s) {\n      if (s.isEmpty() || s.length() > 3) return 1;\n      return 2;\n    }\n    return 3;\n  }\n  public static void main(String[] args) {\n    System.out.println(f(\"\") + \" \" + f(\"ab\") + \" \" + f(1));\n  }\n}\n",
        );
        let manifest = &obligations.manifest;
        assert_eq!(manifest.decisions.len(), 1, "{probed}");
        assert_eq!(
            manifest.decisions[0].conditions,
            ["s.isEmpty()", "s.length() > 3"]
        );
        let statements = manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Statement)
            .map(|point| point.source.as_str())
            .collect::<Vec<_>>();
        assert!(statements.contains(&"return 2;"), "{statements:?}");
    }

    /// A line that starts with `+` or `-` is a statement of its own, as a
    /// builder writes its text (`+"more"`); in brackets it goes on with the
    /// line before, and an arrow is no `-`.
    #[test]
    fn a_kotlin_line_starting_with_a_sign_is_a_statement() {
        let (obligations, _) = kotlin(
            "fun page(a: Int, b: Int): Int {\n    p { +\"link\" }\n    +\"more\"\n    // why\n    -b\n    val sum = (a\n        + b)\n    show(a\n        - b)\n    return when (a) {\n        1\n        -> 2\n        else -> 3\n    }\n}\n",
        );
        let statements = obligations
            .manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Statement)
            .map(|point| point.source.lines().next().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            statements,
            [
                "p { +\"link\" }",
                "+\"more\"",
                "-b",
                "val sum = (a",
                "show(a",
                "return when (a) {"
            ]
        );
    }

    /// A statement is measured with the annotations it is written with, and a
    /// probe goes before them: what stands between the two is what the
    /// compiler takes an annotation for. The grammar reads one as a statement
    /// by itself where another function follows.
    #[test]
    fn a_probe_goes_before_a_statement_s_annotations() {
        for (body, first) in [
            ("@OptIn(A::class)\n    return a", "@OptIn(A::class)"),
            ("@OptIn (A::class) return a", "@OptIn (A::class)"),
            (
                "@OptIn(A::class) // why\n    @Suppress(\"X\")\n    return a",
                "@OptIn(A::class)",
            ),
            ("@Marker\n    return a", "@Marker"),
            ("// first\n    return a", "return a"),
            ("g(a) // first\n    return a", "return a"),
            ("@Marker g()\n    return a", "return a"),
        ] {
            for after in ["", "fun g() {}\n"] {
                let source = format!("fun f(a: Int): Int {{\n    {body}\n}}\n{after}");
                let (obligations, _) = kotlin(&source);
                let plain = rewrite_plain(&source, &obligations.edits);
                let last = obligations
                    .manifest
                    .points
                    .iter()
                    .rfind(|point| point.kind == PointKind::Statement)
                    .unwrap_or_else(|| panic!("{plain}"));
                assert_eq!(last.source, "return a", "{plain}");
                let line = source.lines().position(|line| line.ends_with("return a"));
                assert_eq!(last.line, line.unwrap() + 1);
                assert!(
                    obligations
                        .probes
                        .keys()
                        .any(|id| plain.contains(&format!("{RUNTIME_CLASS}.hit({id}); {first}"))),
                    "{first}: {plain}"
                );
            }
        }
        // A loop's flag is declared there too.
        let (_, out) = kotlin(
            "fun f(xs: List<P>) {\n    @Suppress(\"X\")\n    for ((x, y) in xs) { g(x) }\n}\n",
        );
        assert!(out.contains("= false; /*line :2:5*/@Suppress"), "{out}");
    }

    /// A contract named in full opens its function as one imported does: it
    /// stays first, what it holds is not measured, and what follows it on its
    /// line is parted from the probe by one semicolon.
    #[test]
    fn a_contract_named_in_full_stays_first() {
        for contract in ["contract", "kotlin.contracts.contract"] {
            let source = format!(
                "fun f(a: Any?): Boolean {{ {contract} {{ returns(true) implies (a is String && a != null) }}; return a is String }}\n"
            );
            let (obligations, _) = kotlin(&source);
            let plain = rewrite_plain(&source, &obligations.edits);
            assert!(
                plain.contains(&format!("{{ {contract} {{ returns(true)")),
                "{plain}"
            );
            assert!(!plain.contains(";;"), "{plain}");
            assert!(plain.contains("] = 2; com.supercorp"), "{plain}");
            assert!(obligations.manifest.decisions.is_empty());
            assert!(obligations.manifest.limitations.is_empty());
        }
    }

    #[test]
    fn conditional_assignments_keep_their_scope_and_their_result() {
        let field = "static int n; static boolean flag = n == 0 && (n == 0 ? (n = 2) > 0 : false);";
        let method = "static int f(boolean a, boolean b) { int x; if (a && (b ? (x=2)>1 : false)) return x; return 0; }";
        let source = format!(
            r#"class X {{
    {field}
    {method}
    public static void main(String[] args) {{
        java.util.function.BooleanSupplier check = () -> flag && (n == 2 ? (n = 3) > 0 : false);
        System.out.println(check.getAsBoolean() + ":" + f(true, true) + ":" + f(false, true) + ":" + f(true, false));
    }}
}}"#
        );
        let at = source.find("b ? (x=2)").unwrap();
        let source = format!("{source} // $supercov${at}");
        let (_, probed) = java_runs_alike(&source);
        assert!(
            probed.contains(&format!("long $supercov${at}$;")),
            "{probed}"
        );
    }

    /// A Java condition that assigns only where an operator lets it is
    /// recorded in the arms of a conditional on it, from which the compiler
    /// reads what the condition reads: each of these is compiled and run.
    #[test]
    fn a_condition_that_may_assign_is_recorded_in_its_arms() {
        let (_, probed) = java_runs_alike(
            "class X {\n  static int next = 3;\n  static int next() { return next--; }\n  static int f(int n, boolean b) {\n    int x, y, z, w;\n    if (!(n > 1 && (x = next()) > 2)) return 1;\n    if (n > 5 ? (y = next()) > 0 : (y = 7) > 0) x += y;\n    while ((z = next()) > 0) x += z;\n    if (n < 0 || (w = n) > 3) return x;\n    return x + w;\n  }\n  public static void main(String[] args) {\n    for (int n : new int[] {0, 2, 4, 9}) { next = 3 + n; System.out.println(f(n, n > 2)); }\n  }\n}\n",
        );
        assert!(probed.contains("(/*line :6:9*/!("), "{probed}");
        assert!(probed.contains("true) || true : "), "{probed}");
        // The loop's assigns whichever way it goes: the call takes it.
        assert!(
            probed.contains(", /*line :8:12*/(z = next()) > 0)"),
            "{probed}"
        );
    }

    /// A `for` loop on one line, body and all.
    /// A Kotlin lambda's statements are counted where each begins a line, its
    /// value included; a lambda on one line is part of the line it stands in.
    #[test]
    fn the_lines_of_a_kotlin_lambda_are_counted() {
        let source = "fun f(xs: List<Int>) = xs.map { x ->\n    // why\n    val a = x * 2\n    @Suppress(\"X\")\n    g(a)\n    a\n    for (y in xs) {\n        g(y)\n    }\n    a + x\n    // last\n}\nfun h(xs: List<Int>) = xs.map { it + 1 }.also { g(it) }\nval none = { x: Int ->\n}\nval local = {\n    fun inner() = 1\n}\nval noted = {\n    @Suppress(\"X\") a.b\n}\n";
        let (obligations, rewritten) = kotlin(source);
        let mut lines = obligations
            .manifest
            .points
            .iter()
            .filter(|point| point.kind == PointKind::Statement)
            .map(|point| point.line)
            .collect::<Vec<_>>();
        lines.sort_unstable();
        // Not the bare `a` of line 6, which does nothing where it stands.
        assert_eq!(lines, [3, 5, 8, 10], "{rewritten}");
        assert!(
            parse(&rewritten, JvmLanguage::Kotlin).is_ok(),
            "{rewritten}"
        );
        // The loop has its two outcomes, as in a function.
        assert_eq!(obligations.manifest.branches.len(), 1, "{rewritten}");
    }

    #[test]
    fn a_kotlin_loop_on_one_line_records_whether_it_ran() {
        let source =
            "fun f(xs: List<Int>): Int { var n = 0; for (x in xs) { n += x }; return n }\n";
        let (obligations, _) = kotlin(source);
        let plain = rewrite_plain(source, &obligations.edits);
        assert!(plain.contains(" = 2 };  com.supercorp"), "{plain}");
        assert!(obligations.manifest.limitations.is_empty());
    }

    /// A Kotlin loop's body may be one statement, on its own line too: the
    /// probe before it goes with it into braces, or the loop would run the
    /// probe and leave the statement for after.
    #[test]
    fn a_kotlin_loop_s_one_statement_stays_in_the_loop() {
        for (head, body) in [
            ("for (x in xs)", "n += x"),
            ("while (n < 3)", "n++"),
            ("for (x in xs)", "// why\n        println(x)"),
        ] {
            let source =
                format!("fun f(xs: List<Int>) {{\n    var n = 0\n    {head}\n        {body}\n}}\n");
            let (obligations, _) = kotlin(&source);
            let plain = rewrite_plain(&source, &obligations.edits);
            let statement = body.rsplit("  ").next().unwrap();
            let (before, after) = obligations
                .probes
                .keys()
                .find_map(|id| {
                    plain.split_once(&format!("{RUNTIME_CLASS}.hit({id}); {statement} }}"))
                })
                .expect(&plain);
            assert!(before.contains("{ "), "{plain}");
            assert!(obligations.manifest.limitations.is_empty(), "{plain}");
            assert_eq!(
                after.contains("_scvRan"),
                head.starts_with("for"),
                "{plain}"
            );
        }
        // An `if` alone in the loop closes before what follows the loop.
        let (_, out) =
            kotlin("fun f(xs: List<Int>) {\n    for (x in xs)\n        if (x > 1) println(x)\n}\n");
        assert!(out.contains("} }; if (!_scvRan"), "{out}");
        // One with no body has nothing to brace, and says so.
        let (obligations, _) = kotlin("fun f(xs: List<Int>) {\n    for (x in xs);\n}\n");
        assert_eq!(obligations.manifest.limitations.len(), 1);
    }

    /// What follows `by b` in a class's header is the class's body.
    #[test]
    fn a_class_that_delegates_has_its_body() {
        let source = "class A(b: B) : B by b {\n    val x: Int? = null\n    override fun f(): Int { return 1 }\n}\n";
        let tree = parse(source, JvmLanguage::Kotlin).unwrap();
        let shape = tree.root_node().to_sexp();
        assert!(shape.contains("class_body"), "{shape}");
        assert!(!shape.contains("lambda"), "{shape}");
    }

    /// Kotlin that ordinary projects hold and the grammar did not read.
    #[test]
    fn kotlin_found_in_projects_is_read() {
        for source in [
            "private enum class C {\n    public,\n    private;\n}\n",
            "fun f(override: List<Int>) = when {\n    a -> b { c<D>() }\n    override.isNotEmpty() -> 1\n    else -> 2\n}\n",
            "fun f() {\n    internal.write(1)\n    inline = true\n    return 1\n}\n",
            "annotation class A(val paths: Array<String> = [])\n",
            "fun f() {\n    try {\n        g()\n    } catch (\n        @Suppress(\"x\") t: Throwable,\n    ) {\n        h()\n    }\n}\n",
            "val a = b[1] as String?\n\n/** c */\nval d = 1\n",
            "@JvmName(\"get\") public fun Type.asTypeName(): TypeName = TypeName.get(this, m())\n",
            "fun f(c: Char) = when (c) {\n    'a' -> 1\n    else if c.isDigit() -> 2\n    else -> 3\n}\n",
            "fun <\n    reified A,\n    B : Any,\n> f(): Pair<\n    A,\n    B,\n> {\n    return g(1)\n}\n",
            "fun f() {\n    while (!final) {\n        final = true\n    }\n}\n",
            "fun f() = when {\n    !initialized -> 1\n    !in_use -> 2\n    else -> 3\n}\n",
            "fun f(x: Int) = when (x) {\n    !in y -> 1\n    else -> if (x !in z) 2 else 3\n}\n",
            "val which = names(df).(this)().toList()\n",
            "@JvmName(\"get\") open fun Type.asTypeName(): TypeName = TypeName.get(this, m())\n",
        ] {
            parse(source, JvmLanguage::Kotlin)
                .unwrap_or_else(|error| panic!("{error:?}\n{source}"));
        }
    }

    #[test]
    fn a_java_annotation_before_varargs_is_read() {
        let source = "class A {\n  int f(@N T @N @a.B ... xs) {\n    return g(xs);\n  }\n}\n";
        assert!(parse(source, JvmLanguage::Java).is_ok());
        let blank = without_varargs_annotations(source);
        assert_eq!(blank.len(), source.len());
        assert!(blank.contains("f(@N T         ... xs)"), "{blank}");
        for plain in ["f(T ... xs)", "f(T[] ... xs)", "// ..."] {
            assert_eq!(without_varargs_annotations(plain), plain);
        }
        let (_, out) = java(source);
        assert!(out.contains("@N T @N @a.B ... xs"), "{out}");
    }

    /// A call written where a keyword touches what it takes needs a space
    /// before it.
    #[test]
    fn what_would_run_into_a_keyword_is_parted_from_it() {
        assert!(runs_together("return", "com"));
        assert!(runs_together("a$", "_b") && runs_together("a_", "1"));
        assert!(!runs_together("return ", "com") && !runs_together("return", "(com"));
        assert!(!runs_together("", "com") && !runs_together("return", ""));
        let (_, probed) = java_runs_alike(
            "class X {\n  static boolean f(boolean a, boolean b) {\n    return!a || b;\n  }\n  public static void main(String[] args) {\n    System.out.println(f(true, false) + \" \" + f(false, false));\n  }\n}\n",
        );
        assert!(probed.contains("return "), "{probed}");
        // Two probes at one place take one space.
        let edits = ["a", "b"].map(|text| GoEdit {
            at: 6,
            rank: 1,
            text: text.into(),
        });
        assert_eq!(rewrite_plain("return(1)", &edits), "return ba(1)");
    }

    /// An equality on a safe cast narrows what is cast, which no contract
    /// tells Kotlin before 2: where the function goes on with the name, the
    /// condition stays as written.
    #[test]
    fn an_equality_on_a_safe_cast_stays_as_written() {
        for (after, narrows) in [("x.length", true), ("1", false)] {
            let source = format!(
                "fun f(x: Any?): Int {{\n    if ((x as? String)?.length == 3) return {after}\n    return 0\n}}\n"
            );
            let (obligations, out) = kotlin(&source);
            assert!(obligations.manifest.limitations.is_empty(), "{out}");
            assert_eq!(obligations.manifest.branches[0].alternatives.len(), 2);
            assert_eq!(out.contains(kotlin_conditions::BRANCH), !narrows, "{out}");
        }
        // One on the name itself is measured, and says what is not null.
        let (obligations, out) = kotlin(
            "fun f(x: String?): Int {\n    if (x == \"a\" || x?.length == 2) return x.length\n    return 0\n}\n",
        );
        assert!(obligations.manifest.limitations.is_empty());
        let prefixes = ["0L".into(), format!("{RUNTIME_CLASS}.prefix(0)")];
        for (index, prefix) in prefixes.iter().enumerate() {
            let call = format!(
                "{}(0, {index}, {prefix}, x, \"\", ",
                kotlin_conditions::CONDITION
            );
            assert!(out.contains(&call), "{out}");
        }
    }

    // Coverage of the plain rewrite.

    /// The plain rewrite leaves a source with no edits as it is, and puts
    /// edits at one offset in rank order with no position comments.
    #[test]
    fn a_plain_rewrite_inserts_only_its_edits() {
        assert_eq!(rewrite_plain("a + b", &[]), "a + b");
        let edit = |at: usize, rank: i32, text: &str| GoEdit {
            at,
            rank,
            text: text.into(),
        };
        assert_eq!(
            rewrite_plain(
                "a + b",
                &[edit(0, 2, "("), edit(5, 1, ")"), edit(0, 1, "f")]
            ),
            "f(a + b)"
        );
    }
}
