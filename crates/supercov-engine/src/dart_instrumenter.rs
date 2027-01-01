//! Supercov-owned Dart parsing, obligation discovery and probe placement.
//!
//! The Dart VM counts the lines and branches a whole test file ran. It says
//! neither which test reached one nor what a condition's operands came to. So
//! Supercov reads the source, and runs a copy of it that writes down what it
//! reached.
//!
//! A probe compares a variable of its own with the number of the test that
//! runs, and calls the runtime only the first time that test comes by. Its
//! number may prove several obligations at once: the first statement of a
//! function's body proves the function entered, and the first one of an `if`'s
//! body that its condition held, so neither costs a probe of its own. Which
//! obligations a number proves is known here and nowhere in the program that
//! runs.
//!
//! Dart works out what a variable can hold from the conditions before it, so
//! what is written around one has to leave what the compiler learns from it as
//! it was. `((c)?(P||true):(!P&&false))` is true exactly where `c` is, and the
//! compiler knows it. What is written around a value has that value's type,
//! since the other side of `P?(v):n` is a `Never`.
//!
//! Nothing inserted holds a line break, so every line Dart reports is the
//! author's. The variables are declared on a line after the last.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Parser, Tree};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};
use crate::go_instrumenter::{GoProbe, GoProbeTarget, parse_failure, stable_obligation_id};

/// Widest decision whose vector the evidence can hold.
const WIDEST: usize = 24;

/// Where a packed vector holds its values and its outcome: the conditions
/// evaluated take the bits below the values.
const VALUE_SHIFT: u32 = 24;
const OUTCOME_SHIFT: u32 = 48;

/// One file's obligations, and how to write the copy of it that observes
/// them. Numbers, probes and decisions count from the file's own start: where
/// a project's other files leave off is known when all are read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DartFileObligations {
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    /// The probes each number proves.
    pub numbers: BTreeMap<u64, Vec<u64>>,
    /// Where each point begins and ends.
    pub ranges: BTreeMap<String, (usize, usize)>,
    /// How many numbers the file takes.
    pub taken: u64,
    /// The files it names as its parts.
    pub parts: Vec<String>,
    /// The library it says it is a part of, by its file or its name, where it
    /// is one: it has that one's imports.
    pub part_of: Option<String>,
    /// Where an import can go without moving a line.
    import: Option<usize>,
    edits: Vec<Edit>,
    /// What holds something during an evaluation, declared with the probes'
    /// variables: whether each is an object.
    library: Vec<(u32, bool)>,
}

/// Where a file's numbers begin in its project's, and what it calls the
/// runtime by.
#[derive(Debug, Clone, Copy)]
pub struct DartPlace<'a> {
    /// The file's own number, which its variables are named after.
    pub file: usize,
    /// How many numbers the files before this one take.
    pub numbers: u64,
    /// The runtime's address, as a string of Dart's.
    pub runtime: &'a str,
}

/// Part of what is inserted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Piece {
    /// Capture the current test inside a synchronous body.
    Scope,
    Text(Cow<'static, str>),
    /// Writes a number, as a statement.
    Hit(u64),
    /// Writes a number, as an expression that is true.
    Check(u64),
    /// A number, as an argument.
    Number(u64),
    /// The name of what holds something.
    Holder(u32),
    /// The number it holds.
    Held(Held),
}

/// A number that starts at zero each time the statement or the value it is
/// part of is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    name: u32,
    /// Whether it is a field of an object: a pattern's variable cannot be
    /// assigned in its own case.
    field: bool,
}

/// Where among the insertions of one offset this one goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Side {
    /// After an expression that ends here, the innermost first.
    After,
    /// After a statement that ends here, the innermost first.
    Behind,
    /// Between.
    Here,
    /// Before what begins here, the outermost first.
    Before,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Edit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<usize>,
    at: usize,
    /// Where the source goes on: past `at` where what is written replaces it.
    until: usize,
    side: Side,
    /// The other end of what it goes around, and the order it was made in,
    /// both so that sorting puts what encloses outside.
    other: i64,
    order: i64,
    pieces: Vec<Piece>,
}

impl Edit {
    fn key(&self) -> (usize, Side, i64, i64) {
        (self.at, self.side, self.other, self.order)
    }
}

fn text(text: &'static str) -> Piece {
    Piece::Text(Cow::Borrowed(text))
}

/// Where what holds something during an evaluation is declared, so that a
/// function that calls itself, an exception and an `await` cannot mix two
/// evaluations up.
#[derive(Debug, Clone, Copy)]
enum Slot {
    /// Before the statement, by the edit that is there.
    Statement(usize),
    /// Around the value, by the edits before and after it.
    Value(usize, usize),
    /// At the end of the file: before Dart 3 no expression can declare one.
    Library,
}

/// Where a condition's value leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Condition(usize),
    Outcome(bool),
}

struct Condition<'t> {
    node: Node<'t>,
    /// Where it leads when true, and when false.
    next: [Next; 2],
    /// Of the ways to the conditions it leads to, how many come before those
    /// through here.
    before: [usize; 2],
    /// The ways to here, each the packed vector of what was evaluated on it.
    /// None, where the conditions are too many for one.
    ways: Vec<u64>,
}

impl Condition<'_> {
    /// Whether its value does not say what was evaluated before it.
    fn has_several_ways(&self) -> bool {
        self.ways.len() > 1
    }

    /// What is written where the value of `side` leads to the condition `next`:
    /// which of the ways there it is, where there are several.
    fn leads_to(&self, next: &Condition, side: usize, held: Held) -> Option<Vec<Piece>> {
        let before = self.before[side];
        let change = match (next.has_several_ways(), self.has_several_ways()) {
            (true, false) => "=",
            (true, true) if before > 0 => "+=",
            _ => return None,
        };
        Some(vec![
            text("_$s.b("),
            Piece::Held(held),
            Piece::Text(format!("{change}{before})").into()),
        ])
    }
}

/// A condition something branches on.
struct Shape<'t> {
    node: Node<'t>,
    conditions: Vec<Condition<'t>>,
}

impl Shape<'_> {
    /// Whether only what it came to is asked about.
    fn plain(&self) -> bool {
        self.conditions.len() == 1 || self.conditions.len() > WIDEST
    }

    /// Whether a number written where it was true, and where it was false,
    /// says how it came to that: there is one way to.
    fn told_by_outcome(&self) -> [bool; 2] {
        [true, false].map(|outcome| {
            let ends = self.conditions.iter().map(|condition| {
                let ends = condition.next.iter();
                let ends = ends.filter(|next| **next == Next::Outcome(outcome));
                ends.count() * condition.ways.len()
            });
            self.plain() || ends.sum::<usize>() == 1
        })
    }
}

/// An outcome of a branch: what its id ends in, what it is called, and the
/// number that proves it.
struct Outcome {
    suffix: Cow<'static, str>,
    label: Cow<'static, str>,
    number: u64,
}

fn outcome(suffix: &'static str, label: &'static str, number: u64) -> Outcome {
    Outcome {
        suffix: suffix.into(),
        label: label.into(),
        number,
    }
}

/// A question of a chain, `a?.b` or `a?[b]`: what it asks about, where the
/// operator begins and where its member ends.
struct Question<'t> {
    target: Node<'t>,
    operator: usize,
    end: usize,
}

struct Collector<'s, 't> {
    file: &'s str,
    source: &'s str,
    /// Where each line begins.
    lines: Vec<usize>,
    /// Whether branches are measured: unless the run left them out
    /// (`--metric lines`), when only statements and functions are probed.
    branches_measured: bool,
    /// Whether the file's Dart has patterns: from 3.0.
    patterns: bool,
    points: Vec<PointMeta>,
    branches: Vec<BranchMeta>,
    decisions: Vec<DecisionMeta>,
    limitations: Vec<serde_json::Value>,
    probes: BTreeMap<u64, GoProbe>,
    numbers: BTreeMap<u64, Vec<u64>>,
    ranges: BTreeMap<String, (usize, usize)>,
    taken: u64,
    edits: Vec<Edit>,
    library: Vec<(u32, bool)>,
    held: u32,
    /// The number of each statement asked about, by where it begins.
    statements: HashMap<usize, u64>,
    /// The start of the synchronous function whose own probes these are.
    scope: Option<usize>,
    slot: Slot,
    /// Whether what is read is an `assert`'s: its condition is there to hold,
    /// not to branch.
    asserting: bool,
    /// The variables and parameters in scope, of functions only: reading one
    /// twice changes nothing.
    locals: Vec<&'s str>,
    tree: std::marker::PhantomData<Node<'t>>,
}

/// Reads a file, or says where it stops being Dart.
pub(crate) fn parse(source: &str) -> Result<Tree, String> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_dart::LANGUAGE.into())
        .expect("the grammar is built for this parser");
    let tree = parser
        .parse(source, None)
        .expect("a parser given its language and no time limit returns a tree");
    if tree.root_node().has_error() {
        return Err(parse_failure(&tree, source));
    }
    Ok(tree)
}

/// Where a node begins and ends.
pub(crate) fn range(node: Node) -> (usize, usize) {
    (node.start_byte(), node.end_byte())
}

/// A node's parts that are more than punctuation and words of the language,
/// comments left out. `this` and `super` are values, though the grammar has no
/// name for them.
pub(crate) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| {
            child.is_named() && !child.is_extra() || matches!(child.kind(), "this" | "super")
        })
        .collect()
}

/// The first thing of its kind in a node, a word of the language or a part.
pub(crate) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.kind() == kind)
}

pub(crate) fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

/// A part the grammar never leaves out.
pub(crate) fn part_of<'t>(node: Node<'t>, name: &str) -> Node<'t> {
    field(node, name).expect("the grammar asks for it")
}

/// A node and all it is made of, except what `enter` turns down with all that
/// is in it.
pub(crate) fn within<'t>(
    node: Node<'t>,
    enter: impl Fn(&Node<'t>) -> bool,
) -> impl Iterator<Item = Node<'t>> {
    let mut nodes = vec![node];
    std::iter::from_fn(move || {
        let node = nodes.pop()?;
        nodes.extend(children(node).into_iter().filter(&enter));
        Some(node)
    })
}

/// What a class, or anything else with members, is called.
pub(crate) fn name_of_class(class: Node) -> Option<Node> {
    let name = field(class, "name")?;
    // An extension type's has its type parameters with it.
    Some(child(name, "identifier").unwrap_or(name))
}

/// Whether a member of `class` that says no type is a constructor, `A();`,
/// and not a method: the grammar takes `b();` for one too.
pub(crate) fn constructs(signature: Node, class: Node, source: &str) -> bool {
    let first = field(signature, "name").map(|name| &source[name.byte_range()]);
    signature.kind() != "constructor_signature"
        || child(signature, "new").is_some()
        || first == name_of_class(class).map(|name| &source[name.byte_range()])
}

/// Whether a statement does something as the code runs, so a test can reach
/// it or not.
fn executable(statement: Node) -> bool {
    match statement.kind() {
        "block" | "empty_statement" | "local_function_declaration" => false,
        "labeled_statement" => children(statement)
            .last()
            .is_some_and(|inner| executable(*inner)),
        "local_variable_declaration" => children(statement).last().is_some_and(|variables| {
            variables.kind() == "pattern_variable_declaration"
                || child(*variables, "const").is_none()
                    && std::iter::once(*variables)
                        .chain(children(*variables))
                        .any(|variable| field(variable, "value").is_some())
        }),
        _ => true,
    }
}

pub(crate) fn unparenthesized(mut expression: Node) -> Node {
    while expression.kind() == "parenthesized_expression" {
        expression = children(expression)[0];
    }
    expression
}

/// Whether control never falls out of a statement's end.
fn leaves(statement: Node) -> bool {
    match statement.kind() {
        "return_statement" | "break_statement" | "continue_statement" | "rethrow_statement" => true,
        "expression_statement" => throws(children(statement)[0]),
        "block" => children(statement).last().is_some_and(|last| leaves(*last)),
        _ => false,
    }
}

fn throws(expression: Node) -> bool {
    unparenthesized(expression).kind() == "throw_expression"
}

/// The operator of a decision: whether it is an "and".
pub(crate) fn connective(node: Node) -> Option<bool> {
    match node.kind() {
        "logical_and_expression" => Some(true),
        "logical_or_expression" => Some(false),
        _ => None,
    }
}

/// What a `!` is in front of.
pub(crate) fn negated(node: Node) -> Option<Node> {
    let operator = field(node, "operator")?;
    (node.kind() == "unary_expression" && operator.kind() == "negation_operator")
        .then(|| children(node)[1])
}

/// The "and" or "or" an expression is, in parentheses or negated or not.
fn is_decision(mut expression: Node) -> bool {
    loop {
        expression = unparenthesized(expression);
        if connective(expression).is_some() {
            return true;
        }
        let Some(operand) = negated(expression) else {
            return false;
        };
        expression = operand;
    }
}

/// Whether a condition is written as a value, so it can go one way only.
fn is_literal(mut expression: Node) -> bool {
    loop {
        expression = unparenthesized(expression);
        let Some(operand) = negated(expression) else {
            return matches!(expression.kind(), "true" | "false");
        };
        expression = operand;
    }
}

/// Whether what a variable starts with is worked out before the program runs.
/// The compiler then gives it at once, and a probe would have it given when
/// it is first asked for.
fn is_constant(value: Node) -> bool {
    match value.kind() {
        "true"
        | "false"
        | "null_literal"
        | "decimal_integer_literal"
        | "hex_integer_literal"
        | "decimal_floating_point_literal"
        | "symbol_literal"
        | "const_object_expression" => true,
        "string_literal" => {
            !within(value, |_| true).any(|node| node.kind() == "template_substitution")
        }
        "list_literal" | "set_or_map_literal" | "record_literal" | "static_member_shorthand" => {
            child(value, "const").is_some()
        }
        "unary_expression" => {
            field(value, "operator").is_some_and(|operator| operator.kind() == "prefix_operator")
                && is_constant(children(value)[1])
        }
        "parenthesized_expression" => is_constant(children(value)[0]),
        _ => false,
    }
}

/// The conditions of a decision in the order they are evaluated, and where
/// each one's two values lead.
///
/// Read from the last to the first, without recursion: where the left side of
/// an "and" leads when true is the first condition of its right side, and a
/// generated chain of a thousand operands is as deep a tree.
fn conditions_of(root: Node) -> Vec<Condition> {
    // The left sides, each read once its right one is.
    let mut lefts = Vec::new();
    let mut backwards = Vec::new();
    let mut expression = root;
    let mut next = [Next::Outcome(true), Next::Outcome(false)];
    loop {
        let inner = unparenthesized(expression);
        if let Some(and) = connective(inner) {
            let operands = children(inner);
            lefts.push((operands[0], and, next));
            expression = operands[1];
            continue;
        }
        if let Some(operand) = negated(inner).filter(|operand| is_decision(*operand)) {
            expression = operand;
            next.reverse();
            continue;
        }
        backwards.push((inner, next));
        let last = backwards.len() - 1;
        let Some((left, and, [yes, no])) = lefts.pop() else {
            let forwards = |next| match next {
                Next::Condition(place) => Next::Condition(last - place),
                outcome => outcome,
            };
            return backwards
                .into_iter()
                .rev()
                .map(|(node, next)| Condition {
                    node,
                    next: next.map(forwards),
                    before: [0; 2],
                    ways: Vec::new(),
                })
                .collect();
        };
        let right = Next::Condition(last);
        expression = left;
        next = if and { [right, no] } else { [yes, right] };
    }
}

/// What a condition's value adds to a packed vector.
fn evaluated(place: usize, value: bool) -> u64 {
    (1 | u64::from(value) << VALUE_SHIFT) << place
}

/// Finds the ways to each condition. `c` of `(a || b) && c` follows a true `a`
/// and a true `b`, and its value does not say which.
fn find_ways(conditions: &mut [Condition]) {
    conditions[0].ways.push(0);
    (0..conditions.len()).for_each(|place| {
        for (side, value) in [true, false].into_iter().enumerate() {
            if let Next::Condition(next) = conditions[place].next[side] {
                let through = conditions[place].ways.iter();
                let through = through.map(|vector| vector | evaluated(place, value));
                let through = through.collect::<Vec<_>>();
                conditions[place].before[side] = conditions[next].ways.len();
                conditions[next].ways.extend(through);
            }
        }
    });
}

/// Whether the cases of a `switch` can leave some value without one, however
/// many there are: each compares with a number or a string, or asks something
/// more. A name may be a value of an enum, all of which can be listed.
fn never_all(cases: &[Node]) -> bool {
    cases.iter().all(|case| {
        if field(*case, "guard").is_some() {
            return true;
        }
        let mut cursor = case.walk();
        case.children(&mut cursor)
            .skip_while(|part| part.kind() != "case")
            .skip(1)
            .take_while(|part| part.kind() != ":")
            .filter(|part| !part.is_extra())
            .all(|part| match part.kind() {
                "||" | "&&" | "(" | ")" | "relational_operator" | "equality_operator" => true,
                "constant_pattern" => children(part).last().is_some_and(|value| {
                    is_constant(*value)
                        && !matches!(value.kind(), "true" | "false" | "null_literal")
                        && child(part, "const").is_none()
                }),
                // What an operator compares with.
                _ => is_constant(part),
            })
    })
}

impl<'s, 't> Collector<'s, 't> {
    fn new(file: &'s str, source: &'s str, branches_measured: bool, patterns: bool) -> Self {
        Self {
            file,
            source,
            lines: std::iter::once(0)
                .chain(memchr::memchr_iter(b'\n', source.as_bytes()).map(|at| at + 1))
                .collect(),
            branches_measured,
            patterns,
            points: Vec::new(),
            branches: Vec::new(),
            decisions: Vec::new(),
            limitations: Vec::new(),
            probes: BTreeMap::new(),
            numbers: BTreeMap::new(),
            ranges: BTreeMap::new(),
            taken: 0,
            edits: Vec::new(),
            library: Vec::new(),
            held: 0,
            statements: HashMap::new(),
            scope: None,
            slot: Slot::Library,
            asserting: false,
            locals: Vec::new(),
            tree: std::marker::PhantomData,
        }
    }

    /// Line and column, both from one, the column in bytes.
    fn position(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|start| *start <= at);
        (line, at - self.lines[line - 1] + 1)
    }

    /// The first line of what is written there.
    fn text(&self, (start, end): (usize, usize)) -> String {
        let written = self.source[start..end].lines().next();
        written.unwrap_or_default().trim().to_owned()
    }

    fn id(&self, kind: &str, (start, end): (usize, usize)) -> String {
        stable_obligation_id("dart", self.file, kind, start, end)
    }

    fn limitation(&mut self, at: (usize, usize), kind: &str, reason: &str) {
        let (line, column) = self.position(at.0);
        self.limitations.push(serde_json::json!({
            "id": self.id(kind, at),
            "kind": kind,
            "file": self.file,
            "source": self.text(at),
            "line": line,
            "column": column,
            "reason": reason,
        }));
    }

    /// Whether what is read can branch as far as the run is concerned.
    fn measures(&self) -> bool {
        self.branches_measured && !self.asserting
    }

    // Numbers and what they prove.

    fn number(&mut self) -> u64 {
        self.taken += 1;
        self.taken
    }

    /// The number a statement writes before it runs.
    fn number_of(&mut self, statement: Node) -> u64 {
        let start = statement.start_byte();
        if let Some(number) = self.statements.get(&start) {
            return *number;
        }
        let number = self.number();
        self.statements.insert(start, number);
        number
    }

    fn probe(&mut self, target: GoProbeTarget, at: usize) -> u64 {
        let id = self.probes.len() as u64 + 1;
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

    fn proves(&mut self, number: u64, target: GoProbeTarget, at: usize) {
        let probe = self.probe(target, at);
        self.numbers.entry(number).or_default().push(probe);
    }

    fn point(&mut self, at: (usize, usize), kind: PointKind, label: Option<String>, number: u64) {
        let (line, column) = self.position(at.0);
        let (id, target): (_, fn(String) -> GoProbeTarget) = match kind {
            PointKind::Function => (self.id("function", at), |id| GoProbeTarget::Function { id }),
            PointKind::Statement => (self.id("statement", at), |id| GoProbeTarget::Statement {
                id,
            }),
        };
        self.proves(number, target(id.clone()), at.0);
        self.ranges.insert(id.clone(), at);
        self.points.push(PointMeta {
            id,
            kind,
            file: self.file.to_owned(),
            line,
            column,
            source: self.text(at),
            label,
        });
    }

    fn branch(&mut self, at: (usize, usize), kind: &str, outcomes: Vec<Outcome>) {
        let (line, column) = self.position(at.0);
        let id = self.id("branch", at);
        let alternatives = outcomes
            .into_iter()
            .map(|outcome| {
                let alternative = format!("{id}.{}", outcome.suffix);
                let target = GoProbeTarget::Alternative {
                    branch: id.clone(),
                    alternative: alternative.clone(),
                };
                self.proves(outcome.number, target, at.0);
                BranchAlternativeMeta {
                    id: alternative,
                    label: outcome.label.into_owned(),
                }
            })
            .collect();
        self.branches.push(BranchMeta {
            id,
            kind: kind.to_owned(),
            file: self.file.to_owned(),
            line,
            column,
            source: self.text(at),
            alternatives,
        });
    }

    // What is inserted.

    /// Puts text around an expression. Of two around the same, the one made
    /// first is outside.
    fn wrap(&mut self, around: (usize, usize), before: Vec<Piece>, after: Vec<Piece>) {
        self.surround(around, before, Side::After, after);
    }

    /// `wrap` for a statement.
    fn enclose(&mut self, around: (usize, usize), before: Vec<Piece>, after: Vec<Piece>) {
        self.surround(around, before, Side::Behind, after);
    }

    /// Returns the places of the two edits.
    fn surround(
        &mut self,
        (start, end): (usize, usize),
        before: Vec<Piece>,
        behind: Side,
        after: Vec<Piece>,
    ) -> (usize, usize) {
        let place = self.edits.len();
        let order = place as i64;
        self.edits.push(Edit {
            scope: self.scope,
            at: start,
            until: start,
            side: Side::Before,
            other: -(end as i64),
            order,
            pieces: before,
        });
        self.edits.push(Edit {
            scope: self.scope,
            at: end,
            until: end,
            side: behind,
            other: -(start as i64),
            order: -order,
            pieces: after,
        });
        (place, place + 1)
    }

    /// Writes `pieces` between what is there, or in its place.
    fn insert(&mut self, (at, until): (usize, usize), pieces: Vec<Piece>) {
        self.edits.push(Edit {
            scope: self.scope,
            at,
            until,
            side: Side::Here,
            other: 0,
            order: self.edits.len() as i64,
            pieces,
        });
    }

    /// Writes `number` before what is there is evaluated.
    fn before_value(&mut self, value: (usize, usize), number: u64) {
        self.wrap(
            value,
            vec![text("("), Piece::Check(number), text("?(")],
            vec![text("):_$s.n)")],
        );
    }

    /// Writes where a condition is true and where it is false, each by
    /// something that is always true itself, and leaves the condition as it
    /// was for the compiler too.
    fn observe(&mut self, condition: (usize, usize), checks: [Option<Vec<Piece>>; 2]) {
        let mut end = Vec::new();
        match checks {
            [Some(yes), Some(no)] => {
                end.push(text(")?("));
                end.extend(yes);
                end.push(text("||true):(!"));
                end.extend(no);
                end.push(text("&&false))"));
            }
            [Some(yes), None] => {
                end.push(text(")&&("));
                end.extend(yes);
                end.push(text("||true))"));
            }
            [None, Some(no)] => {
                end.push(text(")||!"));
                end.extend(no);
                end.push(text("&&false)"));
            }
            [None, None] => return,
        }
        self.wrap(condition, vec![text("((")], end);
    }

    /// Something to hold a number during an evaluation.
    fn hold(&mut self) -> Held {
        let field = matches!(self.slot, Slot::Value(..));
        let name = self.declare_holder(field);
        Held { name, field }
    }

    /// An object that holds one, for what is asked inside a call.
    fn holder(&mut self) -> u32 {
        self.declare_holder(true)
    }

    fn declare_holder(&mut self, object: bool) -> u32 {
        let name = self.held;
        self.held += 1;
        match self.slot {
            Slot::Statement(before) => {
                let (declared, start) = if object {
                    ("final ", "=_$s.K();")
                } else {
                    ("var ", "=0;")
                };
                let pieces = [text(declared), Piece::Holder(name), text(start)];
                self.edits[before].pieces.extend(pieces);
            }
            Slot::Value(before, after) => {
                let pieces = [
                    text("(switch(_$s.K()){final "),
                    Piece::Holder(name),
                    text("=>("),
                ];
                self.edits[before].pieces.extend(pieces);
                self.edits[after].pieces.push(text(")})"));
            }
            Slot::Library => self.library.push((name, object)),
        }
        name
    }

    // Names.

    /// Notes the names of a function's parameters, or a pattern's variables.
    fn declare(&mut self, declaration: Node<'t>) {
        let declared = within(declaration, |_| true).filter(|node| {
            matches!(
                node.kind(),
                "formal_parameter"
                    | "field_formal_parameter"
                    | "super_formal_parameter"
                    | "variable_pattern"
            )
        });
        let names = declared.filter_map(|node| {
            let name = field(node, "name").or_else(|| child(node, "identifier"));
            name.map(|name| &self.source[name.byte_range()])
        });
        self.locals.extend(names);
    }

    /// Notes the names of the patterns that are a node's own parts, and the
    /// one it gives without a pattern: `final a in b`, `int c = 1, d`.
    fn declare_in(&mut self, node: Node<'t>) {
        self.locals
            .extend(field(node, "name").map(|name| self.written(name)));
        for part in children(node) {
            match part.kind() {
                "initialized_variable_declaration"
                | "pattern_variable_declaration"
                | "initialized_identifier" => self.declare_in(part),
                kind if kind.ends_with("_pattern") => self.declare(part),
                _ => {}
            }
        }
    }

    fn written(&self, node: Node) -> &'s str {
        &self.source[node.byte_range()]
    }

    /// The name of something the compiler can know more about once it was
    /// looked at: a variable of a function, or a private field.
    fn path(&self, expression: Node) -> Option<&'s str> {
        let end = unparenthesized(expression);
        let mut at = end;
        while at.kind() == "member_expression" {
            at = unparenthesized(part_of(at, "object"));
        }
        let name = self.written(field(end, "property").unwrap_or(end));
        let known = match at.kind() {
            "identifier" | "this" | "super" => name.starts_with('_') || self.is_local(end),
            _ => false,
        };
        known.then_some(name)
    }

    /// Whether a name comes up between two places, other than as a member of
    /// something else where it is a variable's own.
    fn mentions(&self, (start, end): (usize, usize), name: &str, variable: bool) -> bool {
        let part_of_a_name = |byte: Option<&u8>| {
            byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || b"_$".contains(byte))
        };
        let bytes = self.source.as_bytes();
        memchr::memmem::find_iter(&bytes[start..end], name).any(|at| {
            let (before, after) = bytes.split_at(start + at);
            let member = before.ends_with(b".") && !before.ends_with(b"...");
            let longer = part_of_a_name(before.last()) || part_of_a_name(after.get(name.len()));
            !(longer || variable && member)
        })
    }

    // Files and classes.

    fn unit(&mut self, root: Node<'t>) {
        for node in children(root) {
            match node.kind() {
                "function_declaration" | "getter_declaration" | "setter_declaration" => {
                    self.named_function(part_of(node, "signature"), part_of(node, "body"));
                }
                "top_level_variable_declaration" => {
                    let constant =
                        field(node, "modifier").is_some_and(|modifier| modifier.kind() == "const");
                    if !constant {
                        self.variables(node);
                    }
                }
                "class_declaration"
                | "mixin_declaration"
                | "extension_declaration"
                | "extension_type_declaration"
                | "enum_declaration" => self.class(node),
                _ => {}
            }
        }
    }

    fn class(&mut self, class: Node<'t>) {
        let Some(body) = field(class, "body") else {
            return;
        };
        let members = children(body)
            .into_iter()
            .filter(|member| member.kind() == "member_declaration")
            .collect::<Vec<_>>();
        // An enum's constructors are constant whether they say so or not.
        let enumerated = class.kind() == "enum_declaration";
        // `class const A(final int x);` declares its constructor there.
        let constant_header = enumerated || child(class, "const").is_some();
        let constant = constant_header
            || members.iter().any(|member| {
                child(*member, "declaration").is_some_and(|declaration| {
                    child(declaration, "constant_constructor_signature").is_some()
                })
            });
        let mixin = class.kind() == "class_declaration" && child(class, "mixin").is_some();
        for member in members {
            if let Some(declaration) = child(member, "declaration") {
                if let Some(signature) = child(declaration, "constant_constructor_signature") {
                    self.constant_constructor(declaration, signature);
                } else if let Some(signature) = child(declaration, "constructor_signature")
                    .or_else(|| child(declaration, "primary_constructor_body_signature"))
                {
                    let end = child(member, ";").expect("a declaration ends in one");
                    let primary = signature.kind() == "primary_constructor_body_signature";
                    if enumerated && !primary {
                        self.constant_constructor(declaration, signature);
                    } else if !(primary && constant_header)
                        && constructs(signature, class, self.source)
                    {
                        self.bodiless_constructor(declaration, signature, end, mixin);
                    }
                } else {
                    // An object of such a class may be made before the program
                    // runs, with its fields.
                    let fixed = constant && child(declaration, "static").is_none();
                    if child(declaration, "const").is_none() && !fixed {
                        self.variables(declaration);
                    }
                }
            } else {
                let method = child(member, "method_declaration").expect("a member is one of two");
                self.method(method, constant_header);
            }
        }
    }

    fn method(&mut self, method: Node<'t>, constant_header: bool) {
        let (signature, body) = (part_of(method, "signature"), part_of(method, "body"));
        let inner = child(signature, "primary_constructor_body_signature");
        if inner.is_some() && constant_header {
            return;
        }
        if let Some(initializers) = child(inner.unwrap_or(signature), "initializers") {
            let scope = self.locals.len();
            self.declare(signature);
            self.initializers(initializers);
            self.locals.truncate(scope);
        }
        self.named_function(signature, body);
    }

    /// A constructor that can make an object before the program runs holds no
    /// call. Most hold nothing to observe either.
    fn constant_constructor(&mut self, declaration: Node<'t>, signature: Node<'t>) {
        let mut parts = within(declaration, |node| {
            !matches!(node.kind(), "assertion" | "constant_constructor_signature")
        });
        let branches = parts.any(|node| {
            matches!(
                node.kind(),
                "conditional_expression"
                    | "logical_and_expression"
                    | "logical_or_expression"
                    | "if_null_expression"
            )
        });
        if branches && self.branches_measured {
            self.limitation(
                (signature.start_byte(), declaration.end_byte()),
                "const-constructor",
                "a const constructor can hold no call, so which way its conditions went is not observed",
            );
        }
    }

    /// `A(this.x) : y = f(x);`
    fn bodiless_constructor(
        &mut self,
        declaration: Node<'t>,
        signature: Node<'t>,
        end: Node<'t>,
        mixin: bool,
    ) {
        if child(declaration, "external").is_some() {
            return;
        }
        let at = (signature.start_byte(), end.end_byte());
        let name = self.name_of(signature);
        let scope = self.locals.len();
        self.declare(signature);
        if let Some(redirection) = child(declaration, "redirection") {
            // It has no body: its first argument is worked out whenever it is
            // called.
            let arguments = child(redirection, "arguments").map_or_else(Vec::new, children);
            for (place, argument) in arguments.into_iter().enumerate() {
                let value = argument_value(argument);
                let number = (place == 0).then(|| {
                    let number = self.number();
                    self.point(at, PointKind::Function, name.clone(), number);
                    number
                });
                self.value_alone(value, number);
            }
        } else {
            let initializers = child(declaration, "initializers");
            initializers
                .into_iter()
                .for_each(|node| self.initializers(node));
            // A class that is a mixin too may have a constructor only if it
            // does nothing at all.
            let parameters = field(signature, "parameters").map_or(0, |list| children(list).len());
            if !(mixin && initializers.is_none() && parameters == 0) {
                let number = self.number();
                self.point(at, PointKind::Function, name, number);
                self.insert(range(end), vec![text("{"), Piece::Hit(number), text("}")]);
            }
        }
        self.locals.truncate(scope);
    }

    fn initializers(&mut self, initializers: Node<'t>) {
        let entries = children(initializers).into_iter();
        let parts = entries.flat_map(|entry| {
            let parts = children(entry).into_iter();
            parts.map(move |part| (entry, part))
        });
        parts.for_each(|(entry, part)| match part.kind() {
            "field_initializer" => {
                let value = part_of(part, "value");
                if !is_constant(value) {
                    let number = self.number();
                    self.point(range(entry), PointKind::Statement, None, number);
                    self.value_alone(value, Some(number));
                }
            }
            "assertion" => self.assertion(part),
            "arguments" => {
                for argument in children(part) {
                    self.value_alone(argument_value(argument), None);
                }
            }
            _ => {}
        });
    }

    /// The variables of a library or a class. What each starts with is worked
    /// out as an object is made, or when the variable is first asked for.
    fn variables(&mut self, declaration: Node<'t>) {
        let lists = children(declaration).into_iter().filter(|list| {
            matches!(
                list.kind(),
                "initialized_identifier_list" | "static_final_declaration_list"
            )
        });
        for (place, variable) in lists.flat_map(children).enumerate() {
            let Some(value) = field(variable, "value").filter(|value| !is_constant(*value)) else {
                continue;
            };
            let start = if place == 0 {
                after_annotations(declaration)
            } else {
                variable.start_byte()
            };
            let number = self.number();
            self.point(
                (start, value.end_byte()),
                PointKind::Statement,
                None,
                number,
            );
            self.value_alone(value, Some(number));
        }
    }

    // Functions.

    fn named_function(&mut self, signature: Node<'t>, body: Node<'t>) {
        let at = (signature.start_byte(), body.end_byte());
        let name = self.name_of(signature);
        self.function(at, name, Some(signature), body);
    }

    /// What a function is called where it is declared.
    fn name_of(&self, signature: Node<'t>) -> Option<String> {
        let signature = match signature.kind() {
            "method_signature" => children(signature)[0],
            _ => signature,
        };
        if signature.kind() == "operator_signature" {
            let operator = child(signature, "operator").expect("an operator says so");
            let end = part_of(signature, "parameters").start_byte();
            return Some(self.source[operator.start_byte()..end].trim().to_owned());
        }
        let mut cursor = signature.walk();
        let names = signature
            .children_by_field_name("name", &mut cursor)
            .collect::<Vec<_>>();
        let start = names.first()?.start_byte();
        Some(self.source[start..names[names.len() - 1].end_byte()].to_owned())
    }

    fn function(
        &mut self,
        at: (usize, usize),
        name: Option<String>,
        signature: Option<Node<'t>>,
        body: Node<'t>,
    ) {
        let outside = (self.slot, self.asserting, self.locals.len());
        self.asserting = false;
        signature
            .into_iter()
            .for_each(|signature| self.declare(signature));
        // A closure gets its own test on invocation, even inside another
        // synchronous function. A generator or async body can resume in a
        // later test, so keep its zone lookup at every probe.
        let outside_scope = self.scope.take();
        match children(body).first() {
            Some(block) if block.kind() == "block" => {
                // A late local's initializer can run in another zone on
                // its first read, even when declared in synchronous code.
                if block.start_byte() == body.start_byte()
                    && !self.source[block.byte_range()].contains("late")
                {
                    let start = block.start_byte() + 1;
                    self.scope = Some(start);
                    self.insert((start, start), vec![Piece::Scope]);
                }
                let entered = self.block(*block, true).expect("a number was asked for");
                self.point(at, PointKind::Function, name, entered);
            }
            Some(value) if value.kind() != "native" => {
                let number = self.number();
                self.point(at, PointKind::Function, name, number);
                self.point(range(*value), PointKind::Statement, None, number);
                self.value_alone(*value, Some(number));
            }
            _ => {}
        }
        let locals;
        self.scope = outside_scope;
        (self.slot, self.asserting, locals) = outside;
        self.locals.truncate(locals);
    }

    // Statements.

    /// Reads a block. Returns the number written as it is entered, where one
    /// is `asked` for: its first statement's own or, where no code runs there,
    /// one that is put in front.
    fn block(&mut self, block: Node<'t>, asked: bool) -> Option<u64> {
        let scope = self.locals.len();
        let entered = self.body(&children(block), block.start_byte() + 1, asked);
        self.locals.truncate(scope);
        entered
    }

    /// `block` for the statements of a case, which begin at `start`.
    fn body(&mut self, statements: &[Node<'t>], start: usize, asked: bool) -> Option<u64> {
        let first = statements
            .iter()
            .find(|statement| statement.kind() != "empty_statement");
        let entered = asked.then(|| match first {
            Some(first) if executable(*first) => self.number_of(*first),
            _ => {
                let number = self.number();
                self.insert((start, start), vec![Piece::Hit(number)]);
                number
            }
        });
        for (place, statement) in statements.iter().enumerate() {
            let next = statements.get(place + 1).copied();
            self.begin(*statement);
            self.statement(*statement, range(*statement), next);
        }
        entered
    }

    /// Reads what an `if` or a loop runs, in braces if it has none, with
    /// `opening` in front.
    fn arm(&mut self, statement: Node<'t>, mut opening: Vec<Piece>, asked: bool) -> Option<u64> {
        if statement.kind() == "block" {
            let start = statement.start_byte() + 1;
            if !opening.is_empty() {
                self.insert((start, start), opening);
            }
            return self.block(statement, asked);
        }
        opening.insert(0, text("{"));
        let entered = asked.then(|| {
            if executable(statement) {
                return self.number_of(statement);
            }
            let number = self.number();
            opening.push(Piece::Hit(number));
            number
        });
        self.enclose(range(statement), opening, vec![text("}")]);
        let scope = self.locals.len();
        self.begin(statement);
        self.statement(statement, range(statement), None);
        self.locals.truncate(scope);
        entered
    }

    /// Writes a statement's number before it, if code runs there, and makes
    /// room to declare what its evaluation has to hold.
    fn begin(&mut self, statement: Node<'t>) {
        if executable(statement) {
            let number = self.number_of(statement);
            self.point(range(statement), PointKind::Statement, None, number);
            let hit = vec![Piece::Hit(number)];
            let (before, _) = self.surround(range(statement), hit, Side::Behind, Vec::new());
            self.slot = Slot::Statement(before);
        }
    }

    /// Reads one statement, which takes up `around` with its labels. `next`
    /// is the one after it in the same block.
    fn statement(&mut self, statement: Node<'t>, around: (usize, usize), next: Option<Node<'t>>) {
        match statement.kind() {
            "block" => {
                self.block(statement, false);
            }
            "labeled_statement" => {
                // A `break` to the label leads past it too.
                let parts = children(statement);
                self.statement(parts[parts.len() - 1], around, None);
            }
            "local_function_declaration" => {
                let part = |kind| child(statement, kind).expect("a function has both");
                self.named_function(part("function_signature"), part("function_body"));
            }
            "local_variable_declaration" => {
                let constant = children(statement)
                    .last()
                    .is_some_and(|variables| child(*variables, "const").is_some());
                if !constant {
                    self.values(children(statement));
                }
                self.declare_in(statement);
            }
            "if_statement" => self.conditional(statement, next),
            "while_statement" => {
                self.conditional_loop(statement, "while", field(statement, "condition"));
            }
            "for_statement" => self.for_loop(statement, around),
            "do_statement" => {
                let slot = self.slot;
                let body = field(statement, "body").expect("a loop has a body");
                self.arm(body, Vec::new(), false);
                self.slot = slot;
                let condition = field(statement, "condition");
                self.condition(range(statement), "do-while", condition, [None; 2]);
            }
            "switch_statement" => self.switch(statement),
            "try_statement" => self.attempt(statement),
            "assert_statement" => {
                self.assertion(children(statement)[0]);
            }
            _ => self.values(children(statement)),
        }
    }

    /// Reads an `assert`: a test never has to show that it can fail. A
    /// function in it runs like any other.
    fn assertion(&mut self, assertion: Node<'t>) {
        let outside = std::mem::replace(&mut self.asserting, true);
        self.values(children(assertion));
        self.asserting = outside;
    }

    /// An `if`, and each `else if` after it.
    fn conditional(&mut self, statement: Node<'t>, next: Option<Node<'t>>) {
        let scope = self.locals.len();
        let mut node = statement;
        let mut next = next.filter(|next| executable(*next));
        loop {
            let slot = self.slot;
            let consequence = field(node, "consequence").expect("an `if` has a body");
            let otherwise = field(node, "alternative");
            let condition = field(node, "condition").expect("an `if` has a condition");
            let pattern = child(node, "case").is_some();
            let shape = (!pattern).then(|| self.shape(condition)).flatten();
            let asked = match &shape {
                Some(shape) => shape.told_by_outcome(),
                None => [pattern && self.measures(); 2],
            };
            if pattern {
                self.declare_in(node);
            }
            let held = self.arm(consequence, Vec::new(), asked[0]);
            // What comes after a body that always leaves runs only if the
            // condition did not hold.
            next = next.filter(|_| leaves(consequence));
            let mut another = None;
            let failed = match otherwise {
                Some(other) if other.kind() == "if_statement" => {
                    self.enclose(range(other), vec![text("{")], vec![text("}")]);
                    another = Some(other);
                    asked[1].then(|| self.number_of(other))
                }
                Some(other) => self.arm(other, Vec::new(), asked[1]),
                None if !asked[1] => None,
                None => Some(match next {
                    Some(next) => self.number_of(next),
                    None => {
                        let number = self.number();
                        self.enclose(
                            (node.start_byte(), consequence.end_byte()),
                            Vec::new(),
                            vec![text("else{"), Piece::Hit(number), text("}")],
                        );
                        number
                    }
                }),
            };
            self.slot = slot;
            if let Some(shape) = shape {
                let tasks = self.decide(range(node), "if", shape, [held, failed]);
                self.values(tasks);
            } else {
                self.values(vec![condition]);
            }
            if let ([Some(held), Some(failed)], true) = ([held, failed], pattern) {
                let outcomes = vec![
                    outcome("true", "true", held),
                    outcome("false", "false", failed),
                ];
                self.branch(range(node), "if", outcomes);
            }
            if pattern {
                self.guard(node, held);
            }
            let Some(other) = another else {
                break;
            };
            self.begin(other);
            node = other;
        }
        self.locals.truncate(scope);
    }

    /// The condition of a pattern, `case int n when n > 0`: `held` is written
    /// exactly where it is true.
    fn guard(&mut self, case: Node<'t>, held: Option<u64>) {
        let guard = field(case, "guard");
        let at = guard.map_or((0, 0), range);
        self.condition(at, "match-guard", guard, [held, None]);
    }

    fn conditional_loop(&mut self, node: Node<'t>, kind: &str, condition: Option<Node<'t>>) {
        let slot = self.slot;
        let shape = condition.and_then(|condition| self.shape(condition));
        let asked = shape
            .as_ref()
            .is_some_and(|shape| shape.told_by_outcome()[0]);
        let body = field(node, "body").expect("a loop has a body");
        let entered = self.arm(body, Vec::new(), asked);
        self.slot = slot;
        if let Some(shape) = shape {
            let tasks = self.decide(range(node), kind, shape, [entered, None]);
            self.values(tasks);
        } else {
            self.values(condition.into_iter().collect());
        }
    }

    fn for_loop(&mut self, node: Node<'t>, around: (usize, usize)) {
        let scope = self.locals.len();
        if child(node, "in").is_some() {
            let slot = self.slot;
            self.values(field(node, "value").into_iter().collect());
            self.declare_in(node);
            let body = field(node, "body").expect("a loop has a body");
            if self.measures() {
                let ran = self.hold();
                let zero = self.number();
                let after = vec![
                    text("if("),
                    Piece::Held(ran),
                    text("==0){"),
                    Piece::Hit(zero),
                    text("}"),
                ];
                self.enclose(around, Vec::new(), after);
                let opening = vec![Piece::Held(ran), text("=1;")];
                let entered = self
                    .arm(body, opening, true)
                    .expect("a number was asked for");
                let outcomes = vec![
                    outcome("zero", "zero iterations", zero),
                    outcome("entered", "entered", entered),
                ];
                self.branch(range(node), "for-in", outcomes);
            } else {
                self.arm(body, Vec::new(), false);
            }
            self.slot = slot;
        } else {
            let (first, last) = for_parts(node);
            first.iter().for_each(|part| self.declare_in(*part));
            self.values(first);
            self.values(last);
            self.conditional_loop(node, "for", field(node, "condition"));
        }
        self.locals.truncate(scope);
    }

    fn switch(&mut self, node: Node<'t>) {
        let slot = self.slot;
        self.values(field(node, "condition").into_iter().collect());
        let body = field(node, "body").expect("a `switch` has a body");
        let cases = children(body);
        let mut outcomes = Vec::new();
        // The cases with nothing of their own, which run what the next one
        // does.
        let mut group = Vec::new();
        for (place, case) in cases.iter().enumerate() {
            let scope = self.locals.len();
            self.declare_in(*case);
            let colon = child(*case, ":").expect("a case ends in one");
            let statements = children(*case)
                .into_iter()
                .filter(|part| part.start_byte() >= colon.end_byte())
                .collect::<Vec<_>>();
            group.push(*case);
            let last = place + 1 == cases.len();
            let entered = if statements.is_empty() && !last {
                None
            } else {
                let entered = self.body(&statements, colon.end_byte(), self.measures());
                if let Some(number) = entered {
                    let labels = group
                        .iter()
                        .map(|case| self.case_label(*case))
                        .collect::<Vec<_>>();
                    outcomes.push(Outcome {
                        suffix: outcomes.len().to_string().into(),
                        label: labels.join(", ").into(),
                        number,
                    });
                }
                entered
            };
            self.slot = slot;
            let alone = group.len() == 1;
            self.guard(*case, entered.filter(|_| alone));
            if entered.is_some() {
                group.clear();
            }
            self.locals.truncate(scope);
        }
        if !self.measures() {
            return;
        }
        let otherwise = cases
            .last()
            .is_none_or(|case| case.kind() == "switch_statement_default");
        if !otherwise && never_all(&cases) {
            // Which is where a value no case matches goes already.
            let number = self.number();
            let leaves = cases
                .last()
                .and_then(|case| children(*case).last().copied())
                .is_some_and(leaves);
            let mut pieces = Vec::new();
            if !leaves {
                pieces.push(text("break;"));
            }
            pieces.extend([text("default:"), Piece::Hit(number)]);
            let end = body.end_byte() - 1;
            self.insert((end, end), pieces);
            outcomes.push(outcome("none", "no case matched", number));
        }
        if !outcomes.is_empty() {
            self.branch(range(node), "switch", outcomes);
        }
    }

    /// `case 1 when a`, without what ends it.
    fn case_label(&self, case: Node<'t>) -> String {
        let end = child(case, ":").map_or(case.end_byte(), |colon| colon.start_byte());
        let start = child(case, "case").map_or(case.start_byte(), |word| word.start_byte());
        self.on_one_line((start, end))
    }

    fn on_one_line(&self, (start, end): (usize, usize)) -> String {
        let words = self.source[start..end].split_whitespace();
        words.collect::<Vec<_>>().join(" ")
    }

    fn attempt(&mut self, node: Node<'t>) {
        struct Clause<'t> {
            /// Where it begins, and its `catch` ends.
            head: usize,
            block: Node<'t>,
            names: Option<Node<'t>>,
        }
        let slot = self.slot;
        let mut clauses = Vec::new();
        let mut head = None;
        let mut names = None;
        let mut catches_all = false;
        let mut finally = None;
        let mut cursor = node.walk();
        let after_body = node
            .children(&mut cursor)
            .skip_while(|part| part.kind() != "block")
            .skip(1);
        after_body.for_each(|part| match part.kind() {
            "finally_clause" => finally = child(part, "block"),
            "block" => clauses.push(Clause {
                head: head.take().expect("a clause begins before its block"),
                block: part,
                names: names.take(),
            }),
            kind => {
                if kind == "catch_clause" {
                    names = Some(part);
                    catches_all |= head.is_none();
                }
                head.get_or_insert(part.start_byte());
            }
        });
        let measured = self.measures() && !clauses.is_empty();
        let caught = measured.then(|| self.hold());
        let body = field(node, "body").expect("a `try` has a body");
        self.block(body, false);
        let mut outcomes = Vec::new();
        for (place, clause) in clauses.iter().enumerate() {
            let scope = self.locals.len();
            if let Some(names) = clause.names {
                let names = children(names).into_iter();
                self.locals
                    .extend(names.map(|name| &self.source[name.byte_range()]));
            }
            if let Some(caught) = caught {
                let start = clause.block.start_byte() + 1;
                self.insert((start, start), vec![Piece::Held(caught), text("=1;")]);
            }
            if let Some(number) = self.block(clause.block, measured) {
                outcomes.push(Outcome {
                    suffix: format!("catch{place}").into(),
                    label: self
                        .on_one_line((clause.head, clause.block.start_byte()))
                        .into(),
                    number,
                });
            }
            self.locals.truncate(scope);
        }
        finally.into_iter().for_each(|block| {
            self.block(block, false);
        });
        self.slot = slot;
        if let (Some(caught), Some(last)) = (caught, clauses.last()) {
            // Whatever way the `try` is left, a `return` or a `break` too, it
            // is past here. An exception no clause is for has to say so.
            let number = self.number();
            let mut pieces = Vec::new();
            if !catches_all {
                let caught = Piece::Held(caught);
                pieces.extend([text("catch(_){"), caught, text("=1;rethrow;}")]);
            }
            let completed = [
                text("if("),
                Piece::Held(caught),
                text("==0){"),
                Piece::Hit(number),
                text("}"),
            ];
            if let Some(block) = finally {
                let start = block.start_byte() + 1;
                self.insert((start, start), completed.into());
            } else {
                pieces.push(text("finally{"));
                pieces.extend(completed);
                pieces.push(text("}"));
            }
            self.enclose(range(last.block), Vec::new(), pieces);
            outcomes.insert(0, outcome("completed", "completed without catch", number));
            self.branch(range(node), "try", outcomes);
        }
    }

    // Decisions.

    /// What branching on `condition` can show; nothing, where branches are not
    /// measured or it is written as a value.
    fn shape(&self, condition: Node<'t>) -> Option<Shape<'t>> {
        let node = unparenthesized(condition);
        if !self.measures() || is_literal(node) {
            return None;
        }
        let mut conditions = conditions_of(node);
        if conditions.len() <= WIDEST {
            find_ways(&mut conditions);
        }
        Some(Shape { node, conditions })
    }

    /// Reads a condition that something branches on. `at` is what branches,
    /// and `known` are the numbers something else writes exactly where the
    /// condition held, and where it did not.
    fn condition(
        &mut self,
        at: (usize, usize),
        kind: &str,
        condition: Option<Node<'t>>,
        known: [Option<u64>; 2],
    ) {
        let Some(condition) = condition else {
            return;
        };
        let tasks = match self.shape(condition) {
            Some(shape) => self.decide(at, kind, shape, known),
            None => vec![condition],
        };
        self.values(tasks);
    }

    /// `condition` for one whose shape is known. Returns what is still to be
    /// read in it.
    fn decide(
        &mut self,
        at: (usize, usize),
        kind: &str,
        shape: Shape<'t>,
        known: [Option<u64>; 2],
    ) -> Vec<Node<'t>> {
        let told = shape.told_by_outcome();
        let whole = range(shape.node);
        let nodes = shape
            .conditions
            .iter()
            .map(|condition| condition.node)
            .collect();
        if shape.conditions.len() > WIDEST {
            self.limitation(
                whole,
                "decision-too-wide",
                "more than 24 conditions, so only what the decision came to is observed, not whether each condition decided it",
            );
        }
        if shape.plain() {
            let numbers = known.map(|known| known.unwrap_or_else(|| self.number()));
            let checks = [0, 1].map(|side| {
                known[side]
                    .is_none()
                    .then(|| vec![Piece::Check(numbers[side])])
            });
            self.observe(whole, checks);
            let outcomes = vec![
                outcome("true", "true", numbers[0]),
                outcome("false", "false", numbers[1]),
            ];
            self.branch(at, kind, outcomes);
            return nodes;
        }
        let (decision, arms) = self.decision(kind, &shape);
        let conditions = &shape.conditions;
        let several = conditions.iter().any(Condition::has_several_ways);
        let held = several.then(|| self.hold());
        conditions
            .iter()
            .enumerate()
            .for_each(|(place, condition)| {
                let at = range(condition.node);
                let checks = [true, false].map(|value| {
                    let side = usize::from(!value);
                    let outcome = match condition.next[side] {
                        Next::Outcome(outcome) => outcome,
                        Next::Condition(next) => {
                            return condition.leads_to(&conditions[next], side, held?);
                        }
                    };
                    let arm = usize::from(!outcome);
                    let known = known[arm].filter(|_| told[arm]);
                    let first = known.unwrap_or(self.taken + 1);
                    (first..).zip(&condition.ways).for_each(|(number, way)| {
                        if known.is_none() {
                            self.number();
                        }
                        let target = GoProbeTarget::End {
                            decision,
                            vector: way
                                | evaluated(place, value)
                                | u64::from(outcome) << OUTCOME_SHIFT,
                            alternative: arms[arm] as u32,
                        };
                        self.proves(number, target, at.0);
                    });
                    if known.is_some() {
                        return None;
                    }
                    let Some(held) = held.filter(|_| condition.has_several_ways()) else {
                        return Some(vec![Piece::Check(first)]);
                    };
                    let mut pieces = vec![
                        text("_$s.w("),
                        Piece::Number(first),
                        text("+"),
                        Piece::Held(held),
                    ];
                    if matches!(self.slot, Slot::Library) {
                        // An expression that evaluates itself shares it, and is to
                        // leave a number of this end's.
                        let ways = condition.ways.len();
                        pieces.push(Piece::Text(format!("%{ways}").into()));
                    }
                    pieces.push(text(")"));
                    Some(pieces)
                });
                self.observe(at, checks);
            });
        nodes
    }

    /// Declares a decision of several conditions, and the branch its outcomes
    /// are. Returns its place and the probes of the outcomes.
    fn decision(&mut self, kind: &str, shape: &Shape) -> (u32, [u64; 2]) {
        let place = range(shape.node);
        let id = self.id("decision", place);
        let branch = format!("{id}:outcome");
        let arms = [true, false].map(|outcome| {
            self.probe(
                GoProbeTarget::Alternative {
                    branch: branch.clone(),
                    alternative: format!("{branch}:{outcome}"),
                },
                place.0,
            )
        });
        let (line, column) = self.position(place.0);
        // All of it, however many lines it takes: which runs would show each
        // condition is read from it.
        let source = self.written(shape.node).to_owned();
        self.branches.push(BranchMeta {
            alternatives: [true, false]
                .iter()
                .map(|outcome| BranchAlternativeMeta {
                    id: format!("{branch}:{outcome}"),
                    label: outcome.to_string(),
                })
                .collect(),
            id: branch,
            kind: kind.to_owned(),
            file: self.file.to_owned(),
            line,
            column,
            source: source.clone(),
        });
        self.decisions.push(DecisionMeta {
            id,
            file: self.file.to_owned(),
            line,
            column,
            source,
            conditions: shape
                .conditions
                .iter()
                .map(|condition| self.written(condition.node).to_owned())
                .collect(),
            kind: kind.to_owned(),
        });
        (self.decisions.len() as u32 - 1, arms)
    }

    // Values.

    /// Reads a value that no statement holds, which writes `number` before it
    /// is worked out.
    fn value_alone(&mut self, value: Node<'t>, number: Option<u64>) {
        if let Some(number) = number {
            self.before_value(range(value), number);
        }
        let slot = if self.patterns {
            let (before, after) = self.surround(range(value), Vec::new(), Side::After, Vec::new());
            Slot::Value(before, after)
        } else {
            Slot::Library
        };
        let outside = std::mem::replace(&mut self.slot, slot);
        self.values(vec![value]);
        self.slot = outside;
    }

    /// Reads expressions, one after another and without recursion: a string
    /// put together from ten thousand parts is a tree as deep.
    fn values(&mut self, mut tasks: Vec<Node<'t>>) {
        tasks.reverse();
        while let Some(node) = tasks.pop() {
            let from = tasks.len();
            self.value(node, &mut tasks);
            // The first is read first.
            tasks[from..].reverse();
        }
    }

    fn value(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        match node.kind() {
            // Neither runs, or runs before the program does.
            "type"
            | "type_arguments"
            | "type_test"
            | "type_cast"
            | "label"
            | "annotation"
            | "const_object_expression" => {}
            "list_literal" | "set_or_map_literal" | "record_literal"
                if child(node, "const").is_some() => {}
            "static_member_shorthand" if child(node, "const").is_some() => {}
            "function_expression" => {
                let parameters = field(node, "parameters");
                self.function(range(node), None, parameters, part_of(node, "body"));
            }
            "pattern_assignment" | "pattern_variable_declaration" => {
                tasks.extend(children(node).last());
            }
            "initialized_variable_declaration" | "initialized_identifier" => {
                tasks.extend(field(node, "value"));
                let others = children(node).into_iter();
                tasks.extend(others.filter(|other| other.kind() == "initialized_identifier"));
            }
            "logical_and_expression" | "logical_or_expression" | "unary_expression"
                if self.measures() && is_decision(node) =>
            {
                let shape = self.shape(node).expect("it is no single value");
                tasks.extend(self.decide(range(node), "value", shape, [None; 2]));
            }
            "conditional_expression" => self.ternary(node, tasks),
            "if_null_expression" if self.measures() => self.fallback(node, tasks),
            "assignment_expression"
                if self.measures()
                    && field(node, "operator").is_some_and(|sign| sign.kind() == "??=") =>
            {
                self.assigned_unless_set(node);
                tasks.extend(children(node));
            }
            "switch_expression" => self.matching(node, tasks),
            "if_element" => self.if_element(node, tasks),
            "for_element" => {
                self.declare_in(node);
                if child(node, "in").is_some() {
                    tasks.extend(field(node, "value"));
                } else {
                    let (first, last) = for_parts(node);
                    tasks.extend(first.into_iter().chain(last));
                    if let Some(condition) = field(node, "condition") {
                        match self.shape(condition) {
                            Some(shape) => {
                                tasks.extend(self.decide(range(node), "for", shape, [None; 2]));
                            }
                            None => tasks.push(condition),
                        }
                    }
                }
                tasks.extend(field(node, "body"));
            }
            "member_expression"
            | "index_expression"
            | "call_expression"
            | "instantiation_expression"
            | "null_assertion_expression"
            | "null_aware_member_expression"
            | "null_aware_index_expression"
            | "assignable_expression" => self.chain(node, tasks),
            "cascade" => {
                let parts = children(node);
                let asked = parts.get(1).and_then(|section| child(*section, "?.."));
                if let (Some(operator), true) = (asked, self.measures()) {
                    let question = Question {
                        target: parts[0],
                        operator: operator.start_byte(),
                        end: parts[1].end_byte(),
                    };
                    self.ask(range(node), vec![question]);
                }
                tasks.extend(parts);
            }
            "spread_element" => {
                let value = field(node, "value").expect("it spreads something");
                if let (Some(operator), true) = (child(node, "...?"), self.measures()) {
                    let question = Question {
                        target: value,
                        operator: operator.start_byte(),
                        end: value.end_byte(),
                    };
                    self.ask(range(node), vec![question]);
                }
                tasks.push(value);
            }
            _ => tasks.extend(children(node)),
        }
    }

    fn ternary(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        let condition = children(node)[0];
        let arms = ["consequence", "alternative"]
            .map(|name| field(node, name).expect("a conditional has both"));
        match self.shape(condition) {
            Some(shape) => {
                let told = shape.told_by_outcome();
                let known = [0, 1].map(|side| {
                    told[side].then(|| {
                        let number = self.number();
                        self.before_value(range(arms[side]), number);
                        number
                    })
                });
                tasks.extend(self.decide(range(node), "ternary", shape, known));
            }
            None => tasks.push(condition),
        }
        tasks.extend(arms);
    }

    /// `a ?? b`
    fn fallback(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        let operands = children(node);
        let (left, right) = (operands[0], operands[1]);
        // What `a` is known to be after `a ?? throw b` or `a ?? (a = b)` would
        // be lost with something around it. A variable is looked at in front.
        let known_after = self.path(left).filter(|name| {
            let variable = unparenthesized(left).kind() == "identifier";
            throws(right) || self.mentions(range(right), name, variable)
        });
        if known_after.is_none() || self.is_local(left) {
            let (used, other) = (self.number(), self.number());
            if let Some(name) = known_after {
                let before = vec![
                    Piece::Text(format!("(({name}==null||").into()),
                    Piece::Check(used),
                    text(")||true?("),
                ];
                self.wrap(range(node), before, vec![text("):_$s.n)")]);
            } else if self.keeps_type(node) {
                let before = vec![text("(_$s.u["), Piece::Number(used), text("]=")];
                self.wrap(range(left), before, vec![text(")")]);
            } else {
                let after = vec![text(","), Piece::Number(used), text(")")];
                self.wrap(range(left), vec![text("_$s.l(")], after);
            }
            self.before_value(range(right), other);
            let outcomes = vec![
                outcome("left", "left value used", used),
                outcome("right", "right value used", other),
            ];
            self.branch(range(node), "logical-value", outcomes);
        }
        tasks.extend(operands);
    }

    /// Whether it matters that `expression` keeps the type it has where another
    /// is asked for. An operator asks for one, in `a + (b ?? c)` for a `num`,
    /// and gives an `int` where it gets one. A variable that may be null asks
    /// for that, and is known not to be once it is given something that is not.
    /// And what is left of `??` asks for a type of what is right of it.
    fn keeps_type(&self, expression: Node) -> bool {
        let mut at = expression;
        loop {
            let outer = at.parent().expect("a value is part of something");
            match outer.kind() {
                "if_null_expression" if children(outer)[0] != at => return true,
                "await_expression"
                | "cascade"
                | "if_null_expression"
                | "initialized_identifier"
                | "null_assertion_expression"
                | "parenthesized_expression"
                | "switch_expression_case" => {}
                "conditional_expression" if children(outer)[0] != at => {}
                "switch_expression" if at.kind() == "switch_expression_case" => {}
                "unary_expression" if at.kind() == "await_expression" => {}
                "additive_expression"
                | "bitwise_and_expression"
                | "bitwise_or_expression"
                | "bitwise_xor_expression"
                | "multiplicative_expression"
                | "relational_expression"
                | "shift_expression" => return children(outer)[0] != at,
                "assignment_expression" => {
                    let left = field(outer, "left").expect("an assignment has a left side");
                    // Inside an `assignable_expression`.
                    let left = children(left).first().copied().unwrap_or(left);
                    let member = left.next_named_sibling().is_some();
                    return child(outer, "=").is_none() || !member && self.is_local(left);
                }
                "initialized_variable_declaration" => return child(outer, "type").is_some(),
                // Dart has a rule for these two: an `int` where they are given
                // nothing else.
                "arguments" => {
                    let function = outer.parent().and_then(|call| field(call, "function"));
                    let name = function.and_then(|function| field(function, "property"));
                    let name = name.map(|name| self.written(name));
                    return name.is_some_and(|name| name == "clamp" || name == "remainder");
                }
                _ => return false,
            }
            at = outer;
        }
    }

    /// Whether an expression is a variable or a parameter of a function, which
    /// can be read twice.
    fn is_local(&self, expression: Node) -> bool {
        let expression = unparenthesized(expression);
        expression.kind() == "identifier" && self.locals.contains(&self.written(expression))
    }

    /// `a ??= b`: `b` says it was needed, before the whole is asked.
    fn assigned_unless_set(&mut self, node: Node<'t>) {
        let (skipped, assigned) = (self.number(), self.number());
        let (held, before, after) = if self.keeps_type(node) {
            let held = Held {
                name: self.holder(),
                field: true,
            };
            let before = vec![
                text("(_$s.U("),
                Piece::Holder(held.name),
                text(","),
                Piece::Number(skipped),
                text(")[0]="),
            ];
            (held, before, vec![text(")")])
        } else {
            let held = self.hold();
            let after = vec![
                text(","),
                Piece::Held(held),
                text(","),
                Piece::Number(skipped),
                text(")"),
            ];
            let before = vec![text("_$s.z("), Piece::Held(held), text("=0,")];
            (held, before, after)
        };
        self.wrap(range(node), before, after);
        let right = field(node, "right").expect("an assignment has a value");
        self.wrap(
            range(right),
            vec![
                text("(_$s.b("),
                Piece::Held(held),
                text("=1)&&"),
                Piece::Check(assigned),
                text("?("),
            ],
            vec![text("):_$s.n)")],
        );
        let outcomes = vec![
            outcome("skipped", "assignment skipped", skipped),
            outcome("assigned", "right value assigned", assigned),
        ];
        self.branch(range(node), "logical-assignment", outcomes);
    }

    /// `switch (a) { 1 => b, _ => c }`
    fn matching(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        tasks.extend(field(node, "condition"));
        let mut outcomes = Vec::new();
        let cases = children(node)
            .into_iter()
            .filter(|part| part.kind() == "switch_expression_case");
        for case in cases {
            self.declare_in(case);
            let value = *children(case).last().expect("a case has a value");
            let entered = self.measures().then(|| {
                let number = self.number();
                self.before_value(range(value), number);
                let arrow = child(case, "=>").expect("a case has an arrow");
                outcomes.push(Outcome {
                    suffix: outcomes.len().to_string().into(),
                    label: self
                        .on_one_line((case.start_byte(), arrow.start_byte()))
                        .into(),
                    number,
                });
                number
            });
            if let Some(guard) = field(case, "guard") {
                match self.shape(guard) {
                    Some(shape) => {
                        let known = [entered, None];
                        tasks.extend(self.decide(range(guard), "match-guard", shape, known));
                    }
                    None => tasks.push(guard),
                }
            }
            tasks.push(value);
        }
        if !outcomes.is_empty() {
            self.branch(range(node), "switch", outcomes);
        }
    }

    /// `[if (a) b else c]`
    fn if_element(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        let condition = field(node, "condition").expect("an `if` has a condition");
        let consequence = field(node, "consequence").expect("an `if` has an element");
        let alternative = field(node, "alternative");
        if child(node, "case").is_none() {
            match self.shape(condition) {
                Some(shape) => tasks.extend(self.decide(range(node), "if", shape, [None; 2])),
                None => tasks.push(condition),
            }
        } else {
            self.declare_in(node);
            tasks.push(condition);
            // Nothing says that a pattern did not match but the other element.
            let elements = [Some(consequence), alternative].map(|element| {
                let element = element.filter(|_| self.measures())?;
                match element.kind() {
                    "map_element" => field(element, "key"),
                    "spread_element" => field(element, "value"),
                    "if_element"
                    | "for_element"
                    | "null_aware_map_element"
                    | "null_aware_expression_element" => None,
                    _ => Some(element),
                }
            });
            let mut held = None;
            if let [Some(yes), Some(no)] = elements {
                let numbers = [yes, no].map(|element| {
                    let number = self.number();
                    self.before_value(range(element), number);
                    number
                });
                held = Some(numbers[0]);
                let outcomes = vec![
                    outcome("true", "true", numbers[0]),
                    outcome("false", "false", numbers[1]),
                ];
                self.branch(range(node), "if", outcomes);
            }
            if let Some(guard) = field(node, "guard") {
                match self.shape(guard) {
                    Some(shape) => {
                        let known = [held, None];
                        tasks.extend(self.decide(range(guard), "match-guard", shape, known));
                    }
                    None => tasks.push(guard),
                }
            }
        }
        tasks.push(consequence);
        tasks.extend(alternative);
    }

    /// Reads a chain of members, elements and calls, `a?.b.c(d)?[e]`, from its
    /// end to what it starts from.
    fn chain(&mut self, node: Node<'t>, tasks: &mut Vec<Node<'t>>) {
        let mut at = node;
        // The last first.
        let mut questions = Vec::new();
        let mut inner = Vec::new();
        let start = loop {
            let target = match at.kind() {
                "member_expression"
                | "index_expression"
                | "null_aware_member_expression"
                | "null_aware_index_expression"
                | "assignable_expression" => field(at, "object"),
                "call_expression" | "instantiation_expression" => field(at, "function"),
                "null_assertion_expression" => field(at, "value"),
                _ => None,
            };
            let Some(target) = target else {
                break at;
            };
            inner.extend(field(at, "arguments"));
            inner.extend(field(at, "index"));
            if let Some(operator) = child(at, "?.").or_else(|| child(at, "?")) {
                questions.push(Question {
                    target,
                    operator: operator.start_byte(),
                    end: at.end_byte(),
                });
            }
            at = target;
        };
        if !questions.is_empty() && self.measures() {
            questions.reverse();
            // A null skips what is assigned too.
            let assigned = (node.kind() == "assignable_expression")
                .then(|| node.parent())
                .flatten();
            self.ask(range(assigned.unwrap_or(node)), questions);
        }
        if start.kind() == "assignable_expression" {
            // `(a)` and `a` are written so where they are assigned.
            tasks.extend(children(start));
        } else {
            tasks.push(start);
        }
        tasks.extend(inner.into_iter().rev());
    }

    /// The `?.`s of one chain, the first first. One that finds null skips the
    /// rest of the chain and every `?.` in it, which are then not asked: an
    /// object says so where there are several. `whole` is what a null skips.
    fn ask(&mut self, whole: (usize, usize), questions: Vec<Question<'t>>) {
        // In `a?.b(a.c)` the second `a` is known to be no null, which it would
        // not be with something around the first.
        let known_after = |question: &Question<'t>| {
            let name = self.path(question.target)?;
            let variable = unparenthesized(question.target).kind() == "identifier";
            self.mentions((question.target.end_byte(), whole.1), name, variable)
                .then_some(name)
        };
        // `Color?.red` asks nothing, and nor do `int?.parse` and, with a
        // library's name before it, `ui.Color?.red`.
        let names_a_type = |question: &Question<'t>| {
            let target = question.target;
            let (first, name) = match target.kind() {
                "identifier" => (Some(target), Some(target)),
                "member_expression" => (field(target, "object"), field(target, "property")),
                _ => (None, None),
            };
            let name = name.map_or("", |name| self.written(name));
            first.is_some_and(|first| first.kind() == "identifier" && !self.is_local(first))
                && (matches!(name, "bool" | "double" | "int" | "num")
                    || name
                        .trim_start_matches(['_', '$'])
                        .starts_with(|first: char| first.is_ascii_uppercase()))
        };
        if questions.iter().any(names_a_type) {
            return;
        }
        let mut looks = None;
        if let Some(name) = questions.iter().find_map(known_after) {
            if questions.len() > 1 || !self.is_local(questions[0].target) {
                return;
            }
            looks = Some(name.to_owned());
        }
        let several = (questions.len() > 1).then(|| self.holder());
        questions.iter().enumerate().for_each(|(place, question)| {
            let (null, value) = (self.number(), self.number());
            if let Some(name) = &looks {
                let before = vec![
                    Piece::Text(format!("(({name}==null?").into()),
                    Piece::Check(null),
                    text(":"),
                    Piece::Check(value),
                    text(")||true?("),
                ];
                self.wrap(whole, before, vec![text("):_$s.n)")]);
            } else if self.source[question.operator..].starts_with("?..") {
                // What a cascade is given to is what it starts from is too.
                let before = vec![text("(_$s.a["), Piece::Number(null), text("]=")];
                self.wrap(range(question.target), before, vec![text(")")]);
            } else {
                let mut after = vec![
                    text(","),
                    Piece::Number(null),
                    text(","),
                    Piece::Number(value),
                ];
                after.extend(
                    several
                        .into_iter()
                        .flat_map(|name| [text(","), Piece::Holder(name)]),
                );
                after.push(text(")"));
                let call = match (several, place) {
                    (None, _) => "_$s.o(",
                    (Some(_), 0) => "_$s.p(",
                    (Some(_), _) => "_$s.q(",
                };
                self.wrap(range(question.target), vec![text(call)], after);
            }
            self.branch(
                (question.operator, question.end),
                "optional-chain",
                vec![
                    outcome("null", "null, the rest skipped", null),
                    outcome("value", "not null", value),
                ],
            );
        });
    }
}

/// The value of an argument, `b` or `a: b`.
fn argument_value(argument: Node) -> Node {
    match argument.kind() {
        "named_argument" => *children(argument).last().expect("it has a value"),
        _ => argument,
    }
}

/// What a loop with a condition starts with, and does after each round.
fn for_parts<'t>(node: Node<'t>) -> (Vec<Node<'t>>, Vec<Node<'t>>) {
    let parts = |name| {
        let mut cursor = node.walk();
        node.children_by_field_name(name, &mut cursor)
            .filter(Node::is_named)
            .collect()
    };
    (parts("init"), parts("update"))
}

/// Where a declaration begins, past what is noted about it.
fn after_annotations(declaration: Node) -> usize {
    let mut cursor = declaration.walk();
    declaration
        .children(&mut cursor)
        .find(|part| part.kind() != "annotation" && !part.is_extra())
        .map_or(declaration.start_byte(), |part| part.start_byte())
}

/// A string of Dart's without its quotes, or a name.
fn unquoted(written: &str) -> String {
    written.trim_matches(['\'', '"']).to_owned()
}

/// Where an import can go without moving a line, in a file of these parts:
/// nowhere in one that has none.
pub(crate) fn import_place(top: &[Node]) -> Option<usize> {
    let first = top
        .iter()
        .find(|node| !matches!(node.kind(), "script_tag" | "library_name"))?;
    let directive = matches!(first.kind(), "import_or_export" | "part_directive");
    // `library a;` alone: what comes after it may begin with a comment that is
    // about it.
    let library = top.iter().find(|node| node.kind() == "library_name");
    Some(match library {
        Some(library) if !directive => library.end_byte(),
        _ => first.start_byte(),
    })
}

/// `source`, a library, with `import` among those it has.
pub(crate) fn with_import(source: &str, import: &str) -> Result<String, String> {
    let tree = parse(source)?;
    let place = import_place(&children(tree.root_node())).unwrap_or(source.len());
    let (before, after) = source.split_at(place);
    Ok(format!("{before}{import}{after}"))
}

fn main_body<'t>(source: &str, tree: &'t Tree) -> Option<(usize, Node<'t>)> {
    let top = children(tree.root_node());
    let main = top.iter().find(|node| {
        node.kind() == "function_declaration"
            && field(**node, "signature")
                .and_then(|signature| field(signature, "name"))
                .is_some_and(|name| &source[name.byte_range()] == "main")
    });
    let body = main
        .and_then(|main| field(*main, "body"))
        .and_then(|body| children(body).first().copied());
    Some((import_place(&top)?, body?))
}

/// A test file needs just two insertion points. Try an empty body at the
/// first likely opening brace. Use the prefix only if the parser confirms
/// that the brace opens a top-level main. Dart still compiles the entire
/// unchanged body. This shortcut never applies to code we measure.
fn main_header(source: &str) -> Option<Tree> {
    let name = source.find("main(")?;
    let open = name + source[name..].find('{')?;
    if open > source.len() / 2 || !source.trim_end().ends_with('}') {
        return None;
    }
    let head = format!("{}}}", &source[..=open]);
    let tree = parse(&head).ok()?;
    let (_, body) = main_body(&head, &tree)?;
    (body.kind() == "block" && body.start_byte() == open).then_some(tree)
}

/// `source` with `import`, and a `main` that runs `call` first, which is true
/// and has `never` for the other side of a condition: `None` for a file
/// without a `main` of its own.
pub(crate) fn with_call_in_main(
    source: &str,
    import: &str,
    call: &str,
    never: &str,
) -> Result<Option<String>, String> {
    let tree = match main_header(source) {
        Some(tree) => tree,
        None => parse(source)?,
    };
    let Some((place, body)) = main_body(source, &tree) else {
        return Ok(None);
    };
    let (start, end) = range(body);
    let (imports, main) = (&source[..place], &source[place..start]);
    Ok(Some(if body.kind() == "block" {
        let rest = &source[start + 1..];
        format!("{imports}{import}{main}{{{call};{rest}")
    } else {
        let (value, rest) = source[start..].split_at(end - start);
        format!("{imports}{import}{main}({call}?({value}):{never}){rest}")
    }))
}

/// Reads a file's obligations. `file` is the path the report names it by, and
/// `patterns` whether its language version is 3.0 or later. An error says
/// where the source stops being Dart.
pub fn build_dart_obligations(
    file: &str,
    source: &str,
    patterns: bool,
) -> Result<DartFileObligations, String> {
    let branches = crate::metric_selection::selected().branches;
    build_dart_obligations_for(file, source, patterns, branches)
}

fn build_dart_obligations_for(
    file: &str,
    source: &str,
    patterns: bool,
    branches_measured: bool,
) -> Result<DartFileObligations, String> {
    let tree = parse(source)?;
    let root = tree.root_node();
    let mut collector = Collector::new(file, source, branches_measured, patterns);
    collector.unit(root);
    let top = children(root);
    let import = import_place(&top);
    let parts = top
        .iter()
        .filter(|node| node.kind() == "part_directive")
        .filter_map(|node| child(*node, "uri"))
        .map(|uri| unquoted(&source[uri.byte_range()]))
        .collect();
    let part_of = top
        .iter()
        .find(|node| node.kind() == "part_of_directive")
        .and_then(|node| children(*node).last().copied())
        .map(|library| unquoted(&source[library.byte_range()]));
    let mut edits = collector.edits;
    edits.retain(|edit| !edit.pieces.is_empty());
    edits.sort_by_key(Edit::key);
    // In the order they are written: what a statement holds was read before
    // the branch it is.
    collector
        .points
        .sort_by_key(|point| (point.line, point.column));
    collector
        .branches
        .sort_by_key(|branch| (branch.line, branch.column));
    Ok(DartFileObligations {
        manifest: CoverageManifest {
            decisions: collector.decisions,
            points: collector.points,
            branches: collector.branches,
            limitations: collector.limitations,
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: BTreeMap::new(),
            metrics: None,
        },
        probes: collector.probes,
        numbers: collector.numbers,
        ranges: collector.ranges,
        taken: collector.taken,
        parts,
        part_of,
        import,
        edits,
        library: collector.library,
    })
}

impl DartFileObligations {
    /// The file with its probes.
    pub fn render(&self, source: &str, place: &DartPlace) -> String {
        let DartPlace {
            file,
            numbers,
            runtime,
        } = *place;
        let mut declared = BTreeSet::new();
        let import = format!("import {runtime} as _$s;");
        // Avoid adding a local to small methods or shadowing an existing
        // name. Count only probes that can use the captured key.
        let mut uses = HashMap::<usize, usize>::new();
        if !source.contains("_$entry") {
            for edit in &self.edits {
                if let Some(scope) = edit.scope {
                    *uses.entry(scope).or_default() += edit
                        .pieces
                        .iter()
                        .filter(|piece| matches!(piece, Piece::Hit(_) | Piece::Check(_)))
                        .count();
                }
            }
        }
        let mut written = self.write(source, &import, |piece, scope, written| {
            use std::fmt::Write;
            let local = scope.and_then(|start| uses.get(&start)).is_some_and(|n| *n >= 6);
            let key = if local { "_$entry.key" } else { "_$s.e" };
            let done = match piece {
                Piece::Scope => written.write_str(if local { "final _$entry=_$s.scope;" } else { "" }),
                Piece::Text(text) => written.write_str(text),
                Piece::Hit(number) => {
                    declared.insert(*number);
                    let all = numbers + number;
                    write!(
                        written,
                        "if(!_$s.identical(_${file}_{number},{key}))_${file}_{number}=_$s.h({all});"
                    )
                }
                Piece::Check(number) => {
                    declared.insert(*number);
                    let all = numbers + number;
                    write!(
                        written,
                        "(_$s.identical(_${file}_{number},{key})||_$s.b(_${file}_{number}=_$s.h({all})))"
                    )
                }
                Piece::Number(number) => write!(written, "{}", numbers + number),
                Piece::Holder(name) => write!(written, "_$m{file}_{name}"),
                Piece::Held(held) => {
                    let field = if held.field { ".m" } else { "" };
                    write!(written, "_$m{file}_{}{field}", held.name)
                }
            };
            done.expect("a string takes what is written to it");
        });
        let variables = declared
            .iter()
            .map(|number| format!("_${file}_{number}=''"))
            .chain(self.library.iter().map(|(name, object)| {
                let start = if *object { "_$s.K()" } else { "0" };
                format!("_$m{file}_{name}={start}")
            }))
            .collect::<Vec<_>>();
        if !variables.is_empty() {
            written.push_str("\nvar ");
            written.push_str(&variables.join(","));
            written.push_str(";\n");
        }
        written
    }

    /// The file with what is inserted, each piece as `write` has it.
    fn write(
        &self,
        source: &str,
        import: &str,
        mut write: impl FnMut(&Piece, Option<usize>, &mut String),
    ) -> String {
        let mut written = String::with_capacity(source.len() * 3);
        let mut at = 0;
        if let Some(place) = self.import.filter(|_| self.part_of.is_none()) {
            written.push_str(&source[..place]);
            written.push_str(import);
            at = place;
        }
        for edit in &self.edits {
            written.push_str(&source[at..edit.at]);
            at = edit.until;
            edit.pieces
                .iter()
                .for_each(|piece| write(piece, edit.scope, &mut written));
        }
        written.push_str(&source[at..]);
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_as(source: &str, patterns: bool, branches: bool) -> DartFileObligations {
        build_dart_obligations_for("lib/a.dart", source, patterns, branches).unwrap()
    }

    fn read(source: &str) -> DartFileObligations {
        read_as(source, true, true)
    }

    /// The copy of a source, without the import: `<1>` writes a number as a
    /// statement and `<1?>` as an expression, `S` is the runtime, and `m0`
    /// holds something.
    fn copy_of(found: &DartFileObligations, source: &str) -> String {
        found.write(source, "", |piece, _, written| {
            written.push_str(&match piece {
                Piece::Scope => String::new(),
                Piece::Text(text) => text.replace("_$s", "S"),
                Piece::Hit(number) => format!("<{number}>"),
                Piece::Check(number) => format!("<{number}?>"),
                Piece::Number(number) => number.to_string(),
                Piece::Holder(name) => format!("m{name}"),
                Piece::Held(held) => {
                    format!("m{}{}", held.name, if held.field { ".m" } else { "" })
                }
            });
        })
    }

    /// Checks what each source is copied as.
    fn copied(cases: &[(&str, &str)]) {
        copied_as(true, true, cases);
    }

    /// `copied` with a Dart that has patterns or not, and with branches
    /// measured or not.
    fn copied_as(patterns: bool, branches: bool, cases: &[(&str, &str)]) {
        for (source, expected) in cases {
            let found = read_as(source, patterns, branches);
            assert_eq!(copy_of(&found, source), *expected);
        }
    }

    /// A statement writes its number as it begins, and a function's first one
    /// says too that the function was entered. One without a statement to say so
    /// is given it.
    /// A type before `?.` is never null, and nothing can stand around it.
    #[test]
    fn a_type_is_not_asked_whether_it_is_null() {
        let asked = |body: &str| {
            let source = format!("f(num, x) {{ g({body}); }}\n");
            let dart = build_dart_obligations("lib/a.dart", &source, true).unwrap();
            dart.manifest.branches.len()
        };
        for body in [
            "int?.parse(x)",
            "Color?.red",
            "ui.Color?.red",
            "_Own?.of(x)",
        ] {
            assert_eq!(asked(body), 0, "{body}");
        }
        for body in [
            "x?.y",
            "num?.abs()",
            "x.Color?.red",
            "ui.color?.red",
            "it()?.Red",
        ] {
            assert_eq!(asked(body), 1, "{body}");
        }
    }

    #[test]
    fn a_compound_condition_s_branch_is_its_decision_s_outcome() {
        let source = "f(a, b, n) {\n  if (a &&\n      (b || n > 1)) g();\n  while (n > 0 && b) n--;\n  if (a) g();\n  return a ||\n      b;\n}\n";
        let dart = build_dart_obligations("lib/a.dart", source, true).unwrap();
        let named = crate::go_instrumenter::tests::branches_and_whose(&dart.manifest);
        assert_eq!(
            named,
            [
                ("if 2:7 a &&\n      (b || n > 1)", true),
                ("while 4:10 n > 0 && b", true),
                ("if 5:3 if (a) g();", false),
                ("value 6:10 a ||\n      b", true),
            ]
            .map(|(branch, outcome)| (branch.to_owned(), outcome))
        );
    }

    #[test]
    fn only_a_synchronous_body_reuses_its_own_test_key() {
        let copy = |s: &str| {
            read(s).render(
                s,
                &DartPlace {
                    file: 1,
                    numbers: 0,
                    runtime: "'r'",
                },
            )
        };
        let calls = "a(); b(); c(); d(); e(); f();";
        let sync = copy(&format!("f(){{{calls}}}"));
        assert!(sync.contains("{final _$entry=_$s.scope;if("), "{sync}");
        assert_eq!(sync.matches("_$entry.key").count(), 6);
        for prefix in ["async", "async*", "sync*"] {
            let code = copy(&format!("f() {prefix} {{{calls}}}"));
            assert!(!code.contains("_$entry"), "{code}");
        }
        let nested = copy(&format!(
            "f() {{{calls} a(() => b()); a(() async {{{calls}}}); a(() {{{calls}}});}}"
        ));
        assert_eq!(nested.matches("final _$entry=").count(), 2, "{nested}");
        assert!(nested.matches(",_$s.e)").count() >= 7, "{nested}");
        let lazy = copy(&format!(
            "f() {{{calls} late final n = a() ? b() : c(); return () => n;}}"
        ));
        assert!(!lazy.contains("_$entry"), "{lazy}");
        let shadowed = copy(&format!("f(_$entry) {{{calls}}}"));
        assert!(!shadowed.contains("_$entry.key"));
        let small = copy("f() {a(); b();}");
        assert!(!small.contains("_$entry"));
    }

    #[test]
    fn a_statement_writes_its_number_and_a_function_its_first_statements() {
        copied(&[
            (
                "void f() { a(); if (b) { c(); } d(); }",
                "void f() { <1>a(); <2>if (b) { <3>c(); }else{<4>} <5>d(); }",
            ),
            ("f() { }", "f() {<1> }"),
            ("f() { ; }", "f() {<1> ; }"),
            ("f() { ; a(); }", "f() { ; <1>a(); }"),
            ("f() { { a(); } }", "f() {<1> { <2>a(); } }"),
            (
                "f() { int a; const b = 1; final c = d(), e; var (g, h) = i; int j, k = 1; }",
                "f() {<1> int a; const b = 1; <2>final c = d(), e; <3>var (g, h) = i; <4>int j, k = 1; }",
            ),
            (
                "f() { l: a(); m: { break m; } n: for (;;) { continue n; } }",
                "f() { <1>l: a(); m: { <2>break m; } <3>n: for (;;) { <4>continue n; } }",
            ),
            (
                "f() { assert(a); return; }",
                "f() { <1>assert(a); <2>return; }",
            ),
            ("f() => a;", "f() => (<1?>?(a):S.n);"),
            (
                "f() async => await a;",
                "f() async => (<1?>?(await a):S.n);",
            ),
            (
                "f() async { await a; throw b; }",
                "f() async { <1>await a; <2>throw b; }",
            ),
            (
                "f() sync* { yield a; yield* b; }",
                "f() sync* { <1>yield a; <2>yield* b; }",
            ),
            ("f() async* { }", "f() async* {<1> }"),
            (
                "get f => a; set f(v) { a = v; } get g { return a; }",
                "get f => (<1?>?(a):S.n); set f(v) { <2>a = v; } get g { <3>return a; }",
            ),
            (
                "external f(); external get g; external set g(v);",
                "external f(); external get g; external set g(v);",
            ),
            (
                "f() { g() => a; h() { } return g; }",
                "f() {<1> g() => (<2?>?(a):S.n); h() {<3> } <4>return g; }",
            ),
            (
                "f() => a((b) => b, () { c(); }, (d) { }, e: () async => 1);",
                "f() => (<1?>?(a((b) => (<2?>?(b):S.n), () { <3>c(); }, (d) {<4> }, e: () async => (<5?>?(1):S.n))):S.n);",
            ),
            (
                "f() { @a g() { b(); } @c final d = 1; }",
                "f() {<1> @a g() { <2>b(); } <3>@c final d = 1; }",
            ),
        ]);
    }

    /// Methods, accessors and operators are functions, wherever they are declared.
    /// One without a body has nothing to observe.
    #[test]
    fn members_of_a_class_are_functions() {
        copied(&[
            (
                "class A { b() { c(); } get d => e; set d(f) { } operator [](g) => g; static h() async { } i(); external j(); }",
                "class A { b() { <1>c(); } get d => (<2?>?(e):S.n); set d(f) {<3> } operator [](g) => (<4?>?(g):S.n); static h() async {<5> } i(); external j(); }",
            ),
            (
                "mixin A on B { c() => 1; } extension on A { d() => 1; } extension E on A { static e() { } } extension type T(int i) { int get j => i; }",
                "mixin A on B { c() => (<1?>?(1):S.n); } extension on A { d() => (<2?>?(1):S.n); } extension E on A { static e() {<3> } } extension type T(int i) { int get j => (<4?>?(i):S.n); }",
            ),
            (
                "enum E { a, b(1); const E([this.i = 0]); final int i; final j = f(); get k => 1; }",
                "enum E { a, b(1); const E([this.i = 0]); final int i; final j = f(); get k => (<1?>?(1):S.n); }",
            ),
            (
                "enum E { a(1), b(2); E(this.i) : j = i + 1; E.c() : this(3); factory E.d() => a; final int i, j; }",
                "enum E { a(1), b(2); E(this.i) : j = i + 1; E.c() : this(3); factory E.d() => (<1?>?(a):S.n); final int i, j; }",
            ),
            (
                "class A = B with C; class D extends B { }",
                "class A = B with C; class D extends B { }",
            ),
            (
                "abstract class A { b(); int get c; } abstract interface class D { e() => 1; }",
                "abstract class A { b(); int get c; } abstract interface class D { e() => (<1?>?(1):S.n); }",
            ),
            (
                "extension on A { b(); } f() native 'g'; class C { d() native; }",
                "extension on A { b(); } f() native 'g'; class C { d() native; }",
            ),
        ]);
    }

    /// What a constructor without a body does is observed in one it is given. One
    /// that calls another can have none: its first argument says that it was called.
    #[test]
    fn a_constructor_without_a_body_is_given_one() {
        copied(&[
            (
                "class A { A(); A.b(this.c); A.d() : e = f(), g = 1; A.h(super.i) : super.j(k: l(), 2); }",
                "class A { A(){<1>} A.b(this.c){<2>} A.d() : e = (<3?>?(f()):S.n), g = 1{<4>} A.h(super.i) : super.j(k: l(), 2){<5>} }",
            ),
            (
                "class A { A(this.b) { c(); } A.d() : e = 1 { } A.f(g) : h = g ?? 1 { i(); } }",
                "class A { A(this.b) { <1>c(); } A.d() : e = 1 {<2> } A.f(g) : h = (<3?>?(S.l(g,4) ?? (<5?>?(1):S.n)):S.n) { <6>i(); } }",
            ),
            (
                "class A { A() : super(); } mixin class B { B() : c = 1; }",
                "class A { A() : super(){<1>} } mixin class B { B() : c = 1{<2>} }",
            ),
            (
                "class A { A.b() : this(); A.c() : this(1, d: f() ? 1 : 2); A.e() : this.g(h); }",
                "class A { A.b() : this(); A.c() : this((<1?>?(1):S.n), d: f() ? (<2?>?(1):S.n) : (<3?>?(2):S.n)); A.e() : this.g((<4?>?(h):S.n)); }",
            ),
            (
                "class A { factory A.b() = C; factory A.d(e) => A(e); factory A.f() { return A(); } external A.g(); external factory A.h(); }",
                "class A { factory A.b() = C; factory A.d(e) => (<1?>?(A(e)):S.n); factory A.f() { <2>return A(); } external A.g(); external factory A.h(); }",
            ),
            (
                "class A { A.b(c) : assert(c || d, 'e'), f = c && d; }",
                "class A { A.b(c) : assert(c || d, 'e'), f = (<1?>?(((c)||!<2?>&&false) && ((d)?(<3?>||true):(!<4?>&&false))):S.n){<5>} }",
            ),
            (
                "class const A(final int b) { this : assert(b > 1); } class C(var int d) { this : e = f(d); int e; } class G(var int h) { this : assert(h > 1) { i(); } } class const J(final int k) { this { l(); } }",
                "class const A(final int b) { this : assert(b > 1); } class C(var int d) { this : e = f(d){<1>} int e; } class G(var int h) { this : assert(h > 1) { <2>i(); } } class const J(final int k) { this { l(); } }",
            ),
            (
                "enum A(final int b) { c(1); this : assert(b > 0); }",
                "enum A(final int b) { c(1); this : assert(b > 0); }",
            ),
            (
                "mixin class A { A(); A.b(); } mixin class C { C(this.d); } mixin class E { E() { f(); } }",
                "mixin class A { A(); A.b(); } mixin class C { C(this.d){<1>} } mixin class E { E() { <2>f(); } }",
            ),
        ]);
    }

    /// The grammar takes `b();` for a constructor too: a method nothing is said
    /// about, which is without a body where it is the class's subclasses' to give.
    #[test]
    fn a_method_without_a_type_is_no_constructor() {
        copied(&[
            (
                "abstract class A { b(); c() { d(); } A(); A.e(); new f(); new(); }",
                "abstract class A { b(); c() { <1>d(); } A(){<2>} A.e(){<3>} new f(){<4>} new(){<5>} }",
            ),
            (
                "mixin M { b(); } extension type T<X>(int i) { T.b() : i = 1; T() : i = f(); } enum E { a; const E(); b(); }",
                "mixin M { b(); } extension type T<X>(int i) { T.b() : i = 1{<1>} T() : i = (<2?>?(f()):S.n){<3>} } enum E { a; const E(); b(); }",
            ),
        ]);
    }

    /// An object of a class with a `const` constructor may be made before the
    /// program runs, so neither that constructor nor its fields hold a probe.
    #[test]
    fn a_const_constructor_can_hold_no_call() {
        copied(&[
            (
                "class A { const A(this.b) : c = b; final b, c; final d = f(); static final e = f(); g() => 1; }",
                "class A { const A(this.b) : c = b; final b, c; final d = f(); static final e = (<1?>?(f()):S.n); g() => (<2?>?(1):S.n); }",
            ),
            (
                "class A { const A(b) : c = b ?? 1, super(b ? 1 : 2); const A.d(b) : assert(b && c); const A.e(b) : c = b && b; A.f(b) : c = b; }",
                "class A { const A(b) : c = b ?? 1, super(b ? 1 : 2); const A.d(b) : assert(b && c); const A.e(b) : c = b && b; A.f(b) : c = (<1?>?(b):S.n){<2>} }",
            ),
        ]);
    }

    /// What a variable of a library or a class starts with is a statement, unless
    /// it is known before the program runs.
    #[test]
    fn what_a_variable_starts_with_runs_when_it_is_asked_for() {
        copied(&[
            (
                "var a = f(), b = 1, c = g(); final d = h(); late var e = f(), i; const j = 1; int k = 2;",
                "var a = (<1?>?(f()):S.n), b = 1, c = (<2?>?(g()):S.n); final d = (<3?>?(h()):S.n); late var e = (<4?>?(f()):S.n), i; const j = 1; int k = 2;",
            ),
            (
                "final a = true, b = null, c = 0x1, d = 1.5, e = #f, g = const A(), h = 'a' \"b\", i = -1, j = (1), k = const [1], l = const {1: 2}, m = const (1, 2), n = false;",
                "final a = true, b = null, c = 0x1, d = 1.5, e = #f, g = const A(), h = 'a' \"b\", i = -1, j = (1), k = const [1], l = const {1: 2}, m = const (1, 2), n = false;",
            ),
            (
                "final a = 'b${c}', d = 'e$f', g = -h, i = !j, k = [1], l = {1: 2}, m = (1, 2), n = A(), o = (p);",
                "final a = (<1?>?('b${c}'):S.n), d = (<2?>?('e$f'):S.n), g = (<3?>?(-h):S.n), i = (<4?>?(!j):S.n), k = (<5?>?([1]):S.n), l = (<6?>?({1: 2}):S.n), m = (<7?>?((1, 2)):S.n), n = (<8?>?(A()):S.n), o = (<9?>?((p)):S.n);",
            ),
            (
                "class A { static final a = f(), b = 1; final c = f(); static const d = 1; static var e = f(); late final g = h(this); @i final j = f(); @k static late final l = () { return 1; }; }",
                "class A { static final a = (<1?>?(f()):S.n), b = 1; final c = (<2?>?(f()):S.n); static const d = 1; static var e = (<3?>?(f()):S.n); late final g = (<4?>?(h(this)):S.n); @i final j = (<5?>?(f()):S.n); @k static late final l = (<6?>?(() { <7>return 1; }):S.n); }",
            ),
            (
                "final A a = const .b(1), c = .b(1);",
                "final A a = const .b(1), c = (<1?>?(.b(1)):S.n);",
            ),
        ]);
    }

    /// What an `if` runs says that its condition held, and the `else`, or what
    /// follows a body that leaves, that it did not. One is added where neither
    /// says so.
    #[test]
    fn an_if_reads_its_outcomes_from_what_runs_next() {
        copied(&[
            (
                "f() { if (a) { b(); } }",
                "f() { <1>if (a) { <2>b(); }else{<3>} }",
            ),
            (
                "f() { if (a) b(); c(); }",
                "f() { <1>if (a) {<2>b();}else{<3>} <4>c(); }",
            ),
            (
                "f() { if (a) { } c(); }",
                "f() { <1>if (a) {<2> }else{<3>} <4>c(); }",
            ),
            (
                "f() { if (a) { return; } c(); }",
                "f() { <1>if (a) { <2>return; } <3>c(); }",
            ),
            (
                "f() { if (a) return; else c(); }",
                "f() { <1>if (a) {<2>return;} else {<3>c();} }",
            ),
            (
                "f() { if (a) throw b; c(); }",
                "f() { <1>if (a) {<2>throw b;} <3>c(); }",
            ),
            (
                "f() { if (a) { (throw b); } c(); }",
                "f() { <1>if (a) { <2>(throw b); } <3>c(); }",
            ),
            (
                "f() { if (a) { rethrow; } int c; d(); }",
                "f() { <1>if (a) { <2>rethrow; }else{<3>} int c; <4>d(); }",
            ),
            (
                "f() { for (;;) { if (a) { { break; } } if (b) continue; } }",
                "f() { <1>for (;;) { <2>if (a) {<3> { <4>break; } } <5>if (b) {<6>continue;}else{<7>} } }",
            ),
            (
                "f() { if (a) { return; } else if (b) { return; } c(); }",
                "f() { <1>if (a) { <2>return; } else {<3>if (b) { <4>return; }} <5>c(); }",
            ),
            (
                "f() { if (a) { return; } else if (b) { c(); } d(); }",
                "f() { <1>if (a) { <2>return; } else {<3>if (b) { <4>c(); }else{<5>}} <6>d(); }",
            ),
            (
                "f() { if (a) b(); else if (c) d(); else e(); }",
                "f() { <1>if (a) {<2>b();} else {<3>if (c) {<4>d();} else {<5>e();}} }",
            ),
            (
                "f() { if (a) { ; b(); } else { } }",
                "f() { <1>if (a) { ; <2>b(); } else {<3> } }",
            ),
            (
                "f() { if (a) ; else ; }",
                "f() { <1>if (a) {<2>;} else {<3>;} }",
            ),
            (
                "f() { if (a) int b; if (a) l: b(); if (a) { b() { } } }",
                "f() { <1>if (a) {<2>int b;}else{<3>} <4>if (a) {<5>l: b();}else{<6>} <7>if (a) {<8> b() {<9> } }else{<10>} }",
            ),
            (
                "f() { if (true) { a(); } if (!false) a(); else b(); if ((true)) { return; } c(); }",
                "f() { <1>if (true) { <2>a(); } <3>if (!false) {<4>a();} else {<5>b();} <6>if ((true)) { <7>return; } <8>c(); }",
            ),
            (
                "f() { if (!a) { b(); } if ((a)) { b(); } }",
                "f() { <1>if (!a) { <2>b(); }else{<3>} <4>if ((a)) { <5>b(); }else{<6>} }",
            ),
            (
                "f() { if (a && b) { c(); } }",
                "f() { <1>if (((a)||!<3?>&&false) && ((b)||!<4?>&&false)) { <2>c(); } }",
            ),
            (
                "f() { if (a || b) { return; } c(); }",
                "f() { <1>if (((a)&&(<4?>||true)) || ((b)&&(<5?>||true))) { <2>return; } <3>c(); }",
            ),
            (
                "f() { if (a && b) { c(); } else { d(); } }",
                "f() { <1>if (((a)||!<4?>&&false) && ((b)||!<5?>&&false)) { <2>c(); } else { <3>d(); } }",
            ),
            (
                "f() { if (!(a && !b)) { c(); } else if (d) { } }",
                "f() { <1>if (!(((a)||!<4?>&&false) && ((!b)||!<5?>&&false))) { <2>c(); } else {<3>if (d) {<6> }else{<7>}} }",
            ),
            (
                "f() { if (a case int b) { c(); } }",
                "f() { <1>if (a case int b) { <2>c(); }else{<3>} }",
            ),
            (
                "f() { if (a case int b when b > 1) return; c(); }",
                "f() { <1>if (a case int b when ((b > 1)||!<4?>&&false)) {<2>return;} <3>c(); }",
            ),
            (
                "f() { if (a case int b when b > 1 && c) { } else if (d case 1) { } else { } }",
                "f() { <1>if (a case int b when ((b > 1)||!<4?>&&false) && ((c)||!<5?>&&false)) {<2> } else {<3>if (d case 1) {<6> } else {<7> }} }",
            ),
        ]);
    }

    /// A loop's body says that its condition held. A `for`-`in` has no condition:
    /// something its body sets says whether it ran.
    #[test]
    fn a_loop_says_whether_it_ran() {
        copied(&[
            (
                "f() { while (a) { b(); } }",
                "f() { <1>while (((a)||!<3?>&&false)) { <2>b(); } }",
            ),
            (
                "f() { while (a) b(); }",
                "f() { <1>while (((a)||!<3?>&&false)) {<2>b();} }",
            ),
            (
                "f() { while (a && b) c(); }",
                "f() { <1>while (((a)||!<3?>&&false) && ((b)||!<4?>&&false)) {<2>c();} }",
            ),
            (
                "f() { while (true) { if (a) break; } while (false) { } }",
                "f() { <1>while (true) { <2>if (a) {<3>break;}else{<4>} } <5>while (false) { } }",
            ),
            (
                "f() { while (a) ; }",
                "f() { <1>while (((a)||!<3?>&&false)) {<2>;} }",
            ),
            (
                "f() { while (a) { while (b) { } } }",
                "f() { <1>while (((a)||!<5?>&&false)) { <2>while (((b)||!<4?>&&false)) {<3> } } }",
            ),
            (
                "f() { do b(); while (a); }",
                "f() { <1>do {<2>b();} while (((a)?(<3?>||true):(!<4?>&&false))); }",
            ),
            (
                "f() { do { b(); } while (a || c); do { } while (true); }",
                "f() { <1>do { <2>b(); } while (((a)&&(<3?>||true)) || ((c)?(<4?>||true):(!<5?>&&false))); <6>do { } while (true); }",
            ),
            (
                "f() { for (var i = 0, j = g(); i < 3; i++, h(i)) { a(); } }",
                "f() { <1>for (var i = 0, j = g(); ((i < 3)||!<3?>&&false); i++, h(i)) { <2>a(); } }",
            ),
            (
                "f() { for (;;) { break; } for (i = 0; ; ) b(); }",
                "f() { <1>for (;;) { <2>break; } <3>for (i = 0; ; ) {<4>b();} }",
            ),
            (
                "f() { for (final a in b) { c(); } }",
                "f() { <1>var m0=0;for (final a in b) {m0=1; <3>c(); }if(m0==0){<2>} }",
            ),
            (
                "f() { for (a in b) c(); d(); }",
                "f() { <1>var m0=0;for (a in b) {m0=1;<3>c();}if(m0==0){<2>} <4>d(); }",
            ),
            (
                "f() async { await for (var a in b) { } }",
                "f() async { <1>var m0=0;await for (var a in b) {m0=1;<3> }if(m0==0){<2>} }",
            ),
            (
                "f() { l: for (final (a, b) in c) { break l; } }",
                "f() { <1>var m0=0;l: for (final (a, b) in c) {m0=1; <3>break l; }if(m0==0){<2>} }",
            ),
            (
                "f() { if (a) for (b in c) d(); }",
                "f() { <1>if (a) {<2>var m0=0;for (b in c) {m0=1;<4>d();}if(m0==0){<3>}}else{<5>} }",
            ),
            (
                "f() { for (a in b) for (c in d) { } }",
                "f() { <1>var m0=0;for (a in b) {m0=1;<3>var m1=0;for (c in d) {m1=1;<5> }if(m1==0){<4>}}if(m0==0){<2>} }",
            ),
        ]);
    }

    /// The first statement of a case says that it was taken, for all the cases
    /// that lead to it.
    #[test]
    fn a_switch_says_which_case_it_took() {
        copied(&[
            (
                "f() { switch (a) { case 1: b(); case 2: case 3: c(); break; default: d(); } }",
                "f() { <1>switch (a) { case 1: <2>b(); case 2: case 3: <3>c(); <4>break; default: <5>d(); } }",
            ),
            (
                "f() { switch (a) { case 1: b(); } }",
                "f() { <1>switch (a) { case 1: <2>b(); break;default:<3>} }",
            ),
            (
                "f() { switch (a) { case 1: return; } }",
                "f() { <1>switch (a) { case 1: <2>return; default:<3>} }",
            ),
            (
                "f() { switch (a) { case 'b': case > 1 || (< -1 && 3): c(); break; } }",
                "f() { <1>switch (a) { case 'b': case > 1 || (< -1 && 3): <2>c(); <3>break; default:<4>} }",
            ),
            (
                "f() { switch (a) { case b: case A.c: d(); } }",
                "f() { <1>switch (a) { case b: case A.c: <2>d(); } }",
            ),
            (
                "f() { switch (a) { case true: b(); case false: c(); } switch (a) { case null: b(); } switch (a) { case const (1): b(); } }",
                "f() { <1>switch (a) { case true: <2>b(); case false: <3>c(); } <4>switch (a) { case null: <5>b(); } <6>switch (a) { case const (1): <7>b(); } }",
            ),
            (
                "f() { switch (a) { case int b when b > 1: c(); case [1, var d]: d(); } }",
                "f() { <1>switch (a) { case int b when ((b > 1)||!<3?>&&false): <2>c(); case [1, var d]: <4>d(); } }",
            ),
            (
                "f() { switch (a) { case int b when b > 1: c(); case final b when b || c: case 4 when d: e(); } }",
                "f() { <1>switch (a) { case int b when ((b > 1)||!<3?>&&false): <2>c(); case final b when ((b)&&(<4?>||true)) || ((c)?(<5?>||true):(!<6?>&&false)): case 4 when ((d)?(<8?>||true):(!<9?>&&false)): <7>e(); break;default:<10>} }",
            ),
            (
                "f() { switch (a) { case 1: default: } switch (b) { } }",
                "f() { <1>switch (a) { case 1: default:<2> } <3>switch (b) { } }",
            ),
            (
                "f() { switch (a) { case 1: { b(); } l: case 2: continue l; } }",
                "f() { <1>switch (a) { case 1:<2> { <3>b(); } l: case 2: <4>continue l; default:<5>} }",
            ),
        ]);
    }

    /// Each value of a `switch` that is one says that it was taken.
    #[test]
    fn a_switch_expression_says_which_value_it_took() {
        copied(&[
            (
                "f() => switch (a) { 1 || 2 => b, int c when c > 1 => c, _ => throw d };",
                "f() => (<1?>?(switch (a) { 1 || 2 => (<2?>?(b):S.n), int c when ((c > 1)||!<4?>&&false) => (<3?>?(c):S.n), _ => (<5?>?(throw d):S.n) }):S.n);",
            ),
            (
                "f() => switch (a()) { int b when b > 1 && c => switch (b) { 1 => 2, _ => 3 }, _ when true => 1, _ => 2 };",
                "f() => (<1?>?(switch (a()) { int b when ((b > 1)||!<3?>&&false) && ((c)||!<4?>&&false) => (<2?>?(switch (b) { 1 => (<7?>?(2):S.n), _ => (<8?>?(3):S.n) }):S.n), _ when true => (<5?>?(1):S.n), _ => (<6?>?(2):S.n) }):S.n);",
            ),
            (
                "f() => switch (a) { };",
                "f() => (<1?>?(switch (a) { }):S.n);",
            ),
        ]);
    }

    /// Whatever way a `try` is left, a clause that caught something says so, and
    /// what is behind it looks whether one did.
    #[test]
    fn a_try_says_which_clause_caught() {
        copied(&[
            (
                "f() { try { a(); } catch (b) { c(); } }",
                "f() { <1>var m0=0;try { <2>a(); } catch (b) {m0=1; <3>c(); }finally{if(m0==0){<4>}} }",
            ),
            (
                "f() { try { a(); } on B { } }",
                "f() { <1>var m0=0;try { <2>a(); } on B {m0=1;<3> }catch(_){m0=1;rethrow;}finally{if(m0==0){<4>}} }",
            ),
            (
                "f() { try { a(); } on B catch (b, c) { d(); } on E { } catch (_) { rethrow; } }",
                "f() { <1>var m0=0;try { <2>a(); } on B catch (b, c) {m0=1; <3>d(); } on E {m0=1;<4> } catch (_) {m0=1; <5>rethrow; }finally{if(m0==0){<6>}} }",
            ),
            (
                "f() { try { a(); } on B { c(); } finally { d(); } }",
                "f() { <1>var m0=0;try { <2>a(); } on B {m0=1; <3>c(); }catch(_){m0=1;rethrow;} finally {if(m0==0){<5>} <4>d(); } }",
            ),
            (
                "f() { try { a(); } catch (b) { } finally { } }",
                "f() { <1>var m0=0;try { <2>a(); } catch (b) {m0=1;<3> } finally {if(m0==0){<4>} } }",
            ),
            (
                "f() { try { a(); } finally { b(); } }",
                "f() { <1>try { <2>a(); } finally { <3>b(); } }",
            ),
            (
                "f() { try { } catch (e) { e ?? (throw e); } if (a) try { b(); } on C { } }",
                "f() { <1>var m0=0;try { } catch (e) {m0=1; <2>((e==null||<3?>)||true?(e ?? (<4?>?((throw e)):S.n)):S.n); }finally{if(m0==0){<5>}} <6>if (a) {<7>var m1=0;try { <8>b(); } on C {m1=1;<9> }catch(_){m1=1;rethrow;}finally{if(m1==0){<10>}}}else{<11>} }",
            ),
            (
                "f() { try { return a; } on B<int> catch (e) { try { } on C { } } }",
                "f() { <1>var m0=0;try { <2>return a; } on B<int> catch (e) {m0=1; <3>var m1=0;try { } on C {m1=1;<4> }catch(_){m1=1;rethrow;}finally{if(m1==0){<5>}} }catch(_){m0=1;rethrow;}finally{if(m0==0){<6>}} }",
            ),
        ]);
    }

    /// `&&` and `||` decide a value as they do a branch, and each condition says
    /// what it was where it ends the decision.
    #[test]
    fn a_value_two_conditions_decide_is_a_decision() {
        copied(&[
            (
                "f() => a && b;",
                "f() => (<1?>?(((a)||!<2?>&&false) && ((b)?(<3?>||true):(!<4?>&&false))):S.n);",
            ),
            (
                "f() => a || b;",
                "f() => (<1?>?(((a)&&(<2?>||true)) || ((b)?(<3?>||true):(!<4?>&&false))):S.n);",
            ),
            (
                "f() => a && (b || c);",
                "f() => (<1?>?(((a)||!<2?>&&false) && (((b)&&(<3?>||true)) || ((c)?(<4?>||true):(!<5?>&&false)))):S.n);",
            ),
            (
                "f() => !(a && b);",
                "f() => (<1?>?(!(((a)||!<2?>&&false) && ((b)?(<3?>||true):(!<4?>&&false)))):S.n);",
            ),
            ("f() { return !a; }", "f() { <1>return !a; }"),
            (
                "f() { b(a && c, d: !(e || g)); }",
                "f() { <1>b(((a)||!<2?>&&false) && ((c)?(<3?>||true):(!<4?>&&false)), d: !(((e)&&(<5?>||true)) || ((g)?(<6?>||true):(!<7?>&&false)))); }",
            ),
            (
                "f() { if (a((b) => b && c)) { } }",
                "f() { <1>if (a((b) => (<4?>?(((b)||!<5?>&&false) && ((c)?(<6?>||true):(!<7?>&&false))):S.n))) {<2> }else{<3>} }",
            ),
            (
                "f() => a is int && b as bool;",
                "f() => (<1?>?(((a is int)||!<2?>&&false) && ((b as bool)?(<3?>||true):(!<4?>&&false))):S.n);",
            ),
        ]);
    }

    /// `c` of `(a || b) && c` follows a true `a` and a true `b`.
    #[test]
    fn which_of_several_ways_led_to_a_condition_is_held() {
        copied(&[
            (
                "f() { if ((a || b) && c) { d(); } }",
                "f() { <1>var m0=0;if ((((a)&&(S.b(m0=0)||true)) || ((b)?(S.b(m0=1)||true):(!<3?>&&false))) && ((c)?(S.w(4+m0)||true):(!S.w(6+m0)&&false))) { <2>d(); } }",
            ),
            (
                "f() { while ((a || b) && c) d(); }",
                "f() { <1>var m0=0;while ((((a)&&(S.b(m0=0)||true)) || ((b)?(S.b(m0=1)||true):(!<3?>&&false))) && ((c)?(S.w(4+m0)||true):(!S.w(6+m0)&&false))) {<2>d();} }",
            ),
            (
                "f() => (a || b) && c;",
                "f() => (<1?>?((switch(S.K()){final m0=>((((a)&&(S.b(m0.m=0)||true)) || ((b)?(S.b(m0.m=1)||true):(!<2?>&&false))) && ((c)?(S.w(3+m0.m)||true):(!S.w(5+m0.m)&&false)))})):S.n);",
            ),
            (
                "f() { return ((a && b) || c) ? d : e; }",
                "f() { <1>var m0=0;return ((((a)||!S.b(m0=0)&&false) && ((b)?(<2?>||true):(!S.b(m0=1)&&false))) || ((c)?(S.w(3+m0)||true):(!S.w(5+m0)&&false))) ? d : e; }",
            ),
            (
                "final a = (b || c) && d;",
                "final a = (<1?>?((switch(S.K()){final m0=>((((b)&&(S.b(m0.m=0)||true)) || ((c)?(S.b(m0.m=1)||true):(!<2?>&&false))) && ((d)?(S.w(3+m0.m)||true):(!S.w(5+m0.m)&&false)))})):S.n);",
            ),
            (
                "class A { A() : b = (c || d) && e; A.f() : this((c || d) && e); static final g = [(c || d) && e]; }",
                "class A { A() : b = (<1?>?((switch(S.K()){final m0=>((((c)&&(S.b(m0.m=0)||true)) || ((d)?(S.b(m0.m=1)||true):(!<2?>&&false))) && ((e)?(S.w(3+m0.m)||true):(!S.w(5+m0.m)&&false)))})):S.n){<7>} A.f() : this((<8?>?((switch(S.K()){final m1=>((((c)&&(S.b(m1.m=0)||true)) || ((d)?(S.b(m1.m=1)||true):(!<9?>&&false))) && ((e)?(S.w(10+m1.m)||true):(!S.w(12+m1.m)&&false)))})):S.n)); static final g = (<14?>?((switch(S.K()){final m2=>([(((c)&&(S.b(m2.m=0)||true)) || ((d)?(S.b(m2.m=1)||true):(!<15?>&&false))) && ((e)?(S.w(16+m2.m)||true):(!S.w(18+m2.m)&&false))])})):S.n); }",
            ),
            (
                "f() { if ((a || b) && (c || d) && e) { } }",
                "f() { <1>var m0=0;if ((((a)&&(S.b(m0=0)||true)) || ((b)?(S.b(m0=1)||true):(!<2?>&&false))) && (c || ((d)?(S.b(m0+=2)||true):(!S.w(3+m0)&&false))) && ((e)?(S.w(5+m0)||true):(!S.w(9+m0)&&false))) { } }",
            ),
            (
                "f() { if (a && b || c && d) { } else { } }",
                "f() { <1>var m0=0;if (((a)||!S.b(m0=0)&&false) && ((b)?(<2?>||true):(!S.b(m0=1)&&false)) || ((c)||!S.w(3+m0)&&false) && ((d)?(S.w(5+m0)||true):(!S.w(7+m0)&&false))) { } else { } }",
            ),
            (
                "f() { if ((a || b) && c && d) { } }",
                "f() { <1>var m0=0;if ((((a)&&(S.b(m0=0)||true)) || ((b)?(S.b(m0=1)||true):(!<2?>&&false))) && ((c)||!S.w(3+m0)&&false) && ((d)?(S.w(5+m0)||true):(!S.w(7+m0)&&false))) { } }",
            ),
        ]);
    }

    /// Each value of `a ? b : c` says that it was taken, which says all where one
    /// condition decides.
    #[test]
    fn a_conditional_says_which_value_it_took() {
        copied(&[
            (
                "f() => a ? b : c;",
                "f() => (<1?>?(a ? (<2?>?(b):S.n) : (<3?>?(c):S.n)):S.n);",
            ),
            (
                "f() => a ? b ? 1 : 2 : 3;",
                "f() => (<1?>?(a ? (<2?>?(b ? (<4?>?(1):S.n) : (<5?>?(2):S.n)):S.n) : (<3?>?(3):S.n)):S.n);",
            ),
            (
                "f() => (a && b) ? c : d;",
                "f() => (<1?>?((((a)||!<3?>&&false) && ((b)||!<4?>&&false)) ? (<2?>?(c):S.n) : d):S.n);",
            ),
            ("f() => true ? a : b;", "f() => (<1?>?(true ? a : b):S.n);"),
            (
                "f() => a == null ? b : a;",
                "f() => (<1?>?(a == null ? (<2?>?(b):S.n) : (<3?>?(a):S.n)):S.n);",
            ),
        ]);
    }

    /// `a ?? b` gives its left side to the runtime. Where the right one leaves or
    /// asks for the left again, the compiler knows more about it afterwards: then
    /// a variable is looked at in front, and anything else is left as it is.
    #[test]
    fn a_fallback_says_whether_it_was_needed() {
        copied(&[
            (
                "f(a) => a ?? b;",
                "f(a) => (<1?>?(S.l(a,2) ?? (<3?>?(b):S.n)):S.n);",
            ),
            (
                "f(a) => a.b ?? c ?? d;",
                "f(a) => (<1?>?(S.l(S.l(a.b,4) ?? (<5?>?(c):S.n),2) ?? (<3?>?(d):S.n)):S.n);",
            ),
            (
                "f(a) { a ?? (throw b); a ?? (a = 1); return a; }",
                "f(a) { <1>((a==null||<2?>)||true?(a ?? (<3?>?((throw b)):S.n)):S.n); <4>((a==null||<5?>)||true?(a ?? (<6?>?((a = 1)):S.n)):S.n); <7>return a; }",
            ),
            (
                "f() { a ?? (throw b); _c ?? (throw b); this._d ?? (throw b); e._f ?? (throw b); g()._h ?? (throw b); i.j ?? (throw b); }",
                "f() { <1>S.l(a,2) ?? (<3?>?((throw b)):S.n); <4>_c ?? (throw b); <5>this._d ?? (throw b); <6>e._f ?? (throw b); <7>S.l(g()._h,8) ?? (<9?>?((throw b)):S.n); <10>S.l(i.j,11) ?? (<12?>?((throw b)):S.n); }",
            ),
            (
                "f(a) => a ?? c.a ?? b(aa, a_b);",
                "f(a) => (<1?>?(S.l(S.l(a,4) ?? (<5?>?(c.a):S.n),2) ?? (<3?>?(b(aa, a_b)):S.n)):S.n);",
            ),
            (
                "f(a) => a ?? [...a];",
                "f(a) => (<1?>?(((a==null||<2?>)||true?(a ?? (<3?>?([...a]):S.n)):S.n)):S.n);",
            ),
            (
                "f(a) => (a) ?? [a];",
                "f(a) => (<1?>?(((a==null||<2?>)||true?((a) ?? (<3?>?([a]):S.n)):S.n)):S.n);",
            ),
            (
                "f() { final a = b; a ?? c(a); int d = 1, e = 2; e ?? (throw d); }",
                "f() { <1>final a = b; <2>((a==null||<3?>)||true?(a ?? (<4?>?(c(a)):S.n)):S.n); <5>int d = 1, e = 2; <6>((e==null||<7?>)||true?(e ?? (<8?>?((throw d)):S.n)):S.n); }",
            ),
            (
                "f(final A a, {this.b, required super.c}) => [a ?? (throw 1), b ?? (throw 2), c ?? (throw 3)];",
                "f(final A a, {this.b, required super.c}) => (<1?>?([((a==null||<2?>)||true?(a ?? (<3?>?((throw 1)):S.n)):S.n), ((b==null||<4?>)||true?(b ?? (<5?>?((throw 2)):S.n)):S.n), ((c==null||<6?>)||true?(c ?? (<7?>?((throw 3)):S.n)):S.n)]):S.n);",
            ),
            (
                "f() { var (a, :b) = c; for (final d in e) { d ?? (throw 1); } a ?? (throw 2); b ?? (throw 3); d ?? (throw 4); }",
                "f() { <1>var (a, :b) = c; <2>var m0=0;for (final d in e) {m0=1; <4>((d==null||<5?>)||true?(d ?? (<6?>?((throw 1)):S.n)):S.n); }if(m0==0){<3>} <7>((a==null||<8?>)||true?(a ?? (<9?>?((throw 2)):S.n)):S.n); <10>((b==null||<11?>)||true?(b ?? (<12?>?((throw 3)):S.n)):S.n); <13>S.l(d,14) ?? (<15?>?((throw 4)):S.n); }",
            ),
        ]);
    }

    /// `a ??= b`: what is assigned says so, before the whole is asked.
    #[test]
    fn an_assignment_unless_set_says_whether_it_was_needed() {
        copied(&[
            (
                "f(a) { a ??= b; }",
                "f(a) { <1>var m0=0;S.z(m0=0,a ??= (S.b(m0=1)&&<3?>?(b):S.n),m0,2); }",
            ),
            (
                "f() => a.b ??= c;",
                "f() => (<1?>?((switch(S.K()){final m0=>(S.z(m0.m=0,a.b ??= (S.b(m0.m=1)&&<3?>?(c):S.n),m0.m,2))})):S.n);",
            ),
            (
                "f() { return (a ??= b ??= c); }",
                "f() { <1>var m0=0;final m1=S.K();return (S.z(m0=0,a ??= (S.b(m0=1)&&<3?>?((S.U(m1,4)[0]=b ??= (S.b(m1.m=1)&&<5?>?(c):S.n))):S.n),m0,2)); }",
            ),
            (
                "var a = b ??= c;",
                "var a = (<1?>?((switch(S.K()){final m0=>(S.z(m0.m=0,b ??= (S.b(m0.m=1)&&<3?>?(c):S.n),m0.m,2))})):S.n);",
            ),
        ]);
    }

    /// `1 + (a ?? b)` asks for a `num`, and a call would become one: what is
    /// assigned has the type it has.
    #[test]
    fn a_type_is_kept_where_an_operator_would_give_another() {
        copied(&[
            (
                "f() { a = 1 + (b ?? c); a = 1 * (b ??= c); }",
                "f() { <1>a = 1 + ((S.u[2]=b) ?? (<3?>?(c):S.n)); <4>final m0=S.K();a = 1 * ((S.U(m0,5)[0]=b ??= (S.b(m0.m=1)&&<6?>?(c):S.n))); }",
            ),
            (
                "f() => [1 - (a?.b ?? c), 1 / (d ? a ?? b : c), 1 << (await (a ?? b)), 1 & -(a ?? b), 1 | (a ?? b)!, 1 ^ (a ?? b)];",
                "f() => (<1?>?([1 - ((S.u[2]=S.o(a,4,5)?.b) ?? (<3?>?(c):S.n)), 1 / (d ? (<6?>?((S.u[8]=a) ?? (<9?>?(b):S.n)):S.n) : (<7?>?(c):S.n)), 1 << (await ((S.u[10]=a) ?? (<11?>?(b):S.n))), 1 & -(S.l(a,12) ?? (<13?>?(b):S.n)), 1 | ((S.u[14]=a) ?? (<15?>?(b):S.n))!, 1 ^ ((S.u[16]=a) ?? (<17?>?(b):S.n))]):S.n);",
            ),
            (
                "f() => [(a ?? b) + 1, 1 + ((a ?? b) ? 1 : 2), 1 + c(a ?? b), 1 < (a ?? b), 1 == (a ?? b)];",
                "f() => (<1?>?([(S.l(a,2) ?? (<3?>?(b):S.n)) + 1, 1 + ((S.l(a,6) ?? (<7?>?(b):S.n)) ? (<4?>?(1):S.n) : (<5?>?(2):S.n)), 1 + c(S.l(a,8) ?? (<9?>?(b):S.n)), 1 < ((S.u[10]=a) ?? (<11?>?(b):S.n)), 1 == (S.l(a,12) ?? (<13?>?(b):S.n))]):S.n);",
            ),
            (
                "f() => [1 + switch (a) { 1 => b ?? c, _ => 2 }, 1 + switch (a ?? b) { _ => 2 }];",
                "f() => (<1?>?([1 + switch (a) { 1 => (<2?>?((S.u[4]=b) ?? (<5?>?(c):S.n)):S.n), _ => (<3?>?(2):S.n) }, 1 + switch (S.l(a,7) ?? (<8?>?(b):S.n)) { _ => (<6?>?(2):S.n) }]):S.n);",
            ),
            (
                "f() { a += b ?? c; a = b ?? c; a ??= b ?? c; a -= (b ?? c) + 1; }",
                "f() { <1>a += (S.u[2]=b) ?? (<3?>?(c):S.n); <4>a = S.l(b,5) ?? (<6?>?(c):S.n); <7>var m0=0;S.z(m0=0,a ??= (S.b(m0=1)&&<9?>?((S.u[10]=b) ?? (<11?>?(c):S.n)):S.n),m0,8); <12>a -= (S.l(b,13) ?? (<14?>?(c):S.n)) + 1; }",
            ),
            (
                "f() => [a.clamp(b ?? c, d ?? e), a.remainder(b ?? c), clamp(b ?? c), a.b(c ?? d), a?.clamp(1, b ?? c)];",
                "f() => (<1?>?([a.clamp((S.u[2]=b) ?? (<3?>?(c):S.n), (S.u[4]=d) ?? (<5?>?(e):S.n)), a.remainder((S.u[6]=b) ?? (<7?>?(c):S.n)), clamp(S.l(b,8) ?? (<9?>?(c):S.n)), a.b(S.l(c,10) ?? (<11?>?(d):S.n)), S.o(a,12,13)?.clamp(1, (S.u[14]=b) ?? (<15?>?(c):S.n))]):S.n);",
            ),
            (
                "f(a) { int? b = c ??= d; final e = g ?? (c ??= d); final h = c ??= d; a = c ??= d; i = c ??= d; List? j = (c ??= d)..k(); num l = c ?? d; }",
                "f(a) { <1>final m0=S.K();int? b = (S.U(m0,2)[0]=c ??= (S.b(m0.m=1)&&<3?>?(d):S.n)); <4>final m1=S.K();final e = S.l(g,5) ?? (<6?>?(((S.U(m1,7)[0]=c ??= (S.b(m1.m=1)&&<8?>?(d):S.n)))):S.n); <9>var m2=0;final h = S.z(m2=0,c ??= (S.b(m2=1)&&<11?>?(d):S.n),m2,10); <12>final m3=S.K();a = (S.U(m3,13)[0]=c ??= (S.b(m3.m=1)&&<14?>?(d):S.n)); <15>var m4=0;i = S.z(m4=0,c ??= (S.b(m4=1)&&<17?>?(d):S.n),m4,16); <18>final m5=S.K();List? j = ((S.U(m5,19)[0]=c ??= (S.b(m5.m=1)&&<20?>?(d):S.n)))..k(); <21>num l = (S.u[22]=c) ?? (<23?>?(d):S.n); }",
            ),
            (
                "final a = 1 + (b ??= c);",
                "final a = (<1?>?((switch(S.K()){final m0=>(1 + ((S.U(m0,2)[0]=b ??= (S.b(m0.m=1)&&<3?>?(c):S.n))))})):S.n);",
            ),
        ]);
    }

    /// Each `?.` says whether what it asks about was null, unless one before it
    /// was: then it was not asked.
    #[test]
    fn a_question_of_a_chain_says_what_it_found() {
        copied(&[
            ("f() => a?.b;", "f() => (<1?>?(S.o(a,2,3)?.b):S.n);"),
            (
                "f() => a?.b.c(d).e;",
                "f() => (<1?>?(S.o(a,2,3)?.b.c(d).e):S.n);",
            ),
            ("f() => a?[0];", "f() => (<1?>?(S.o(a,2,3)?[0]):S.n);"),
            (
                "f() => a?.b?.c?[1];",
                "f() => (<1?>?((switch(S.K()){final m0=>(S.q(S.q(S.p(a,2,3,m0)?.b,4,5,m0)?.c,6,7,m0)?[1])})):S.n);",
            ),
            (
                "f() { a?.b = c; a?.b?.c += 1; a?[0] = 1; (a) = b?.c; }",
                "f() { <1>S.o(a,2,3)?.b = c; <4>final m0=S.K();S.q(S.p(a,5,6,m0)?.b,7,8,m0)?.c += 1; <9>S.o(a,10,11)?[0] = 1; <12>(a) = S.o(b,13,14)?.c; }",
            ),
            (
                "f() => a?.b(c?.d, e: g?.h).i<int>()!.j;",
                "f() => (<1?>?(S.o(a,2,3)?.b(S.o(c,4,5)?.d, e: S.o(g,6,7)?.h).i<int>()!.j):S.n);",
            ),
            (
                "f() { A?.b; _A?.b; $A?.b; }",
                "f() { <1>A?.b; <2>_A?.b; <3>$A?.b; }",
            ),
            (
                "f(A, _A, $A) { A?.b; _A?.b; $A?.b; }",
                "f(A, _A, $A) { <1>S.o(A,2,3)?.b; <4>S.o(_A,5,6)?.b; <7>S.o($A,8,9)?.b; }",
            ),
            (
                "f() => a?.b?.c ?? d?.e;",
                "f() => (<1?>?((switch(S.K()){final m0=>(S.l(S.q(S.p(a,4,5,m0)?.b,6,7,m0)?.c,2) ?? (<3?>?(S.o(d,8,9)?.e):S.n))})):S.n);",
            ),
        ]);
    }

    /// In `a?.b(a.c)` the second `a` is known to be no null. A variable is looked
    /// at in front, and anything else is left as it is.
    #[test]
    fn a_question_whose_answer_is_used_again_is_asked_in_front() {
        copied(&[
            (
                "f(a) => a?.b(a.c);",
                "f(a) => (<1?>?(((a==null?<2?>:<3?>)||true?(a?.b(a.c)):S.n)):S.n);",
            ),
            (
                "f(a) { a?.b(c.a, d: aa); a?.b('$a'); a?.b = a.c; }",
                "f(a) { <1>S.o(a,2,3)?.b(c.a, d: aa); <4>S.o(a,5,6)?.b('$a'); <7>((a==null?<8?>:<9?>)||true?(a?.b = a.c):S.n); }",
            ),
            ("f(a) => a?.b?.c(a);", "f(a) => (<1?>?(a?.b?.c(a)):S.n);"),
            (
                "f() { a?.b(a.c); _a?.b(_a.c); this._a?.b(this._a.c); _b._a?.b(_b._a.c); }",
                "f() { <1>S.o(a,2,3)?.b(a.c); <4>_a?.b(_a.c); <5>this._a?.b(this._a.c); <6>_b._a?.b(_b._a.c); }",
            ),
        ]);
    }

    /// What a cascade is given to is what it starts from is too.
    #[test]
    fn a_cascade_says_what_it_was_given_to() {
        copied(&[
            (
                "f() { a?..b()..c = 1; a..b()..c(); }",
                "f() { <1>(S.a[2]=a)?..b()..c = 1; <4>a..b()..c(); }",
            ),
            (
                "f(a) => a?..b(a.c);",
                "f(a) => (<1?>?(((a==null?<2?>:<3?>)||true?(a?..b(a.c)):S.n)):S.n);",
            ),
            (
                "f() => a?.b?..c();",
                "f() => (<1?>?((S.a[2]=S.o(a,4,5)?.b)?..c()):S.n);",
            ),
        ]);
    }

    /// An `if` in a list has no statement to say that it held, and one with a
    /// pattern is told by its elements alone.
    #[test]
    fn what_a_collection_holds_is_read() {
        copied(&[
            (
                "f() => [if (a) 1, if (b) 2 else 3, if (c && d) e];",
                "f() => (<1?>?([if (((a)?(<2?>||true):(!<3?>&&false))) 1, if (((b)?(<4?>||true):(!<5?>&&false))) 2 else 3, if (((c)||!<6?>&&false) && ((d)?(<7?>||true):(!<8?>&&false))) e]):S.n);",
            ),
            (
                "f() => [if (a case int b) b else 2, if (a case 1) 2, if (a case int b when b > 1) b else 2];",
                "f() => (<1?>?([if (a case int b) (<2?>?(b):S.n) else (<3?>?(2):S.n), if (a case 1) 2, if (a case int b when ((b > 1)||!<6?>&&false)) (<4?>?(b):S.n) else (<5?>?(2):S.n)]):S.n);",
            ),
            (
                "f() => {if (a case 1) 'b': 1 else 'c': 2, if (a case 1) ...b else ...{}, if (true) 1: 2};",
                "f() => (<1?>?({if (a case 1) (<2?>?('b'):S.n): 1 else (<3?>?('c'):S.n): 2, if (a case 1) ...(<4?>?(b):S.n) else ...(<5?>?({}):S.n), if (true) 1: 2}):S.n);",
            ),
            (
                "f() => [if (a case 1) if (b) 1 else 2 else 3, if (a case 1) for (b in c) b else 3, if (a case int d when true) 1 else 2, if (a case int d when d > 1 && e) 1];",
                "f() => (<1?>?([if (a case 1) if (((b)?(<2?>||true):(!<3?>&&false))) 1 else 2 else 3, if (a case 1) for (b in c) b else 3, if (a case int d when true) (<4?>?(1):S.n) else (<5?>?(2):S.n), if (a case int d when ((d > 1)||!<6?>&&false) && ((e)?(<7?>||true):(!<8?>&&false))) 1]):S.n);",
            ),
            (
                "f() => {if (a case 1) 'b': ?c else 'd': ?e}; g() => [if (a case 1) ?b else ?c];",
                "f() => (<1?>?({if (a case 1) 'b': ?c else 'd': ?e}):S.n); g() => (<2?>?([if (a case 1) ?b else ?c]):S.n);",
            ),
            (
                "f() => [for (final a in b) a, for (var i = 0; i < 3; i++) i, for (;;) 1, for (var i = 0; true; ) 1, await for (a in b) a?.c];",
                "f() => (<1?>?([for (final a in b) a, for (var i = 0; ((i < 3)?(<2?>||true):(!<3?>&&false)); i++) i, for (;;) 1, for (var i = 0; true; ) 1, await for (a in b) S.o(a,4,5)?.c]):S.n);",
            ),
            (
                "f() => [...a, ...?b, ...?c?.d];",
                "f() => (<1?>?([...a, ...?S.o(b,2,3), ...?S.o(S.o(c,6,7)?.d,4,5)]):S.n);",
            ),
            (
                "f() => {'a': b ?? c, d ? 1 : 2: 3}; g() => (a ? 1 : 2, b: c ? 1 : 2);",
                "f() => (<1?>?({'a': S.l(b,2) ?? (<3?>?(c):S.n), d ? (<4?>?(1):S.n) : (<5?>?(2):S.n): 3}):S.n); g() => (<6?>?((a ? (<7?>?(1):S.n) : (<8?>?(2):S.n), b: c ? (<9?>?(1):S.n) : (<10?>?(2):S.n))):S.n);",
            ),
        ]);
    }

    /// Nor does what is only a type, a name or a note.
    #[test]
    fn what_runs_before_the_program_holds_no_probe() {
        copied(&[
            (
                "f([a = 1 > 2 ? 3 : 4, b]) { const c = 1 > 2 ? 1 : 2; const d = [if (true) 1], e = A(true ? 1 : 2); a(const [true ? 1 : 2], const A(true ? 1 : 2), const {1: true ? 1 : 2}, const (true ? 1 : 2, 1)); }",
                "f([a = 1 > 2 ? 3 : 4, b]) {<1> const c = 1 > 2 ? 1 : 2; const d = [if (true) 1], e = A(true ? 1 : 2); <2>a(const [true ? 1 : 2], const A(true ? 1 : 2), const {1: true ? 1 : 2}, const (true ? 1 : 2, 1)); }",
            ),
            (
                "@A(true ? 1 : 2) f(@A(true ? 1 : 2) a) => b<int?>(a as int?, a is! int?, #c, C.new, d: 1);",
                "@A(true ? 1 : 2) f(@A(true ? 1 : 2) a) => (<1?>?(b<int?>(a as int?, a is! int?, #c, C.new, d: 1)):S.n);",
            ),
            (
                "f() => a(const .b(true ? 1 : 2), .c(d ? 1 : 2));",
                "f() => (<1?>?(a(const .b(true ? 1 : 2), .c(d ? (<2?>?(1):S.n) : (<3?>?(2):S.n)))):S.n);",
            ),
        ]);
    }

    /// A test never has to show that an `assert` can fail. A function in one runs
    /// like any other.
    #[test]
    fn an_assert_is_there_to_hold() {
        copied(&[
            (
                "f() { assert(a && b, c ? 1 : 2); assert(a ?? b); assert(a?.b); assert(a ??= b); assert(() { if (a) { b(); } return c && d; }()); }",
                "f() { <1>assert(a && b, c ? 1 : 2); <2>assert(a ?? b); <3>assert(a?.b); <4>assert(a ??= b); <5>assert(() { <6>if (a) { <7>b(); }else{<8>} <9>return ((c)||!<10?>&&false) && ((d)?(<11?>||true):(!<12?>&&false)); }()); }",
            ),
            (
                "f() { assert([if (a case 1) 2 else 3, if (a case 1 when b) 2, if (a) 1, for (;a;) 1, ...?b].isEmpty); assert((a?..b()) == switch (c) { _ => 1 }); }",
                "f() { <1>assert([if (a case 1) 2 else 3, if (a case 1 when b) 2, if (a) 1, for (;a;) 1, ...?b].isEmpty); <2>assert((a?..b()) == switch (c) { _ => 1 }); }",
            ),
        ]);
    }

    /// The grammar has no name for either.
    #[test]
    fn this_and_super_are_values() {
        copied(&[
            (
                "extension E on bool { a(q) => switch (q) { 0 || 2 => this, _ => this /* no */ }; b(q) => q ? this : super.n(q); c() { return (this); } }",
                "extension E on bool { a(q) => (<1?>?(switch (q) { 0 || 2 => (<2?>?(this):S.n), _ => (<3?>?(this):S.n) /* no */ }):S.n); b(q) => (<4?>?(q ? (<5?>?(this):S.n) : (<6?>?(super.n(q)):S.n)):S.n); c() { <7>return (this); } }",
            ),
            (
                "extension E on bool { a(q) { if (this) c(); if (!this && q) c(); this ? q ?? this : this ?? q; } b() { this?.c; super.a?.b; while (this) { } throw this; } }",
                "extension E on bool { a(q) { <1>if (this) {<2>c();}else{<3>} <4>if (((!this)||!<6?>&&false) && ((q)||!<7?>&&false)) {<5>c();} <8>this ? (<9?>?(S.l(q,11) ?? (<12?>?(this):S.n)):S.n) : (<10?>?(S.l(this,13) ?? (<14?>?(q):S.n)):S.n); } b() { <15>S.o(this,16,17)?.c; <18>S.o(super.a,19,20)?.b; <21>while (((this)||!<23?>&&false)) {<22> } <24>throw this; } }",
            ),
        ]);
    }

    /// A run that measures lines only probes statements and functions.
    #[test]
    fn statements_and_functions_alone_leave_every_branch_as_it_is() {
        copied_as(
            true,
            false,
            &[
                (
                    "f() { if (a && b) return c ?? 1; else if (d) { e ??= g?.h; } else { } }",
                    "f() { <1>if (a && b) {<2>return c ?? 1;} else {<3>if (d) { <4>e ??= g?.h; } else { }} }",
                ),
                (
                    "f() { while (a) b(); do b(); while (a || c); for (; a; ) b(); for (a in b) c(); if (a case 1 when b) c(); }",
                    "f() { <1>while (a) {<2>b();} <3>do {<4>b();} while (a || c); <5>for (; a; ) {<6>b();} <7>for (a in b) {<8>c();} <9>if (a case 1 when b) {<10>c();} }",
                ),
                (
                    "f() { switch (a) { case 1: case 2: b(); case 3: } try { a(); } catch (b) { c(); } on D { } }",
                    "f() { <1>switch (a) { case 1: case 2: <2>b(); case 3: } <3>try { <4>a(); } catch (b) { <5>c(); } on D { } }",
                ),
                (
                    "f() => switch (a) { 1 when b && c => d ? 1 : 2, _ => [if (a) 1 else 2, ...?b, if (a case 1) 1 else 2, for (; a; ) 1] };",
                    "f() => (<1?>?(switch (a) { 1 when b && c => d ? 1 : 2, _ => [if (a) 1 else 2, ...?b, if (a case 1) 1 else 2, for (; a; ) 1] }):S.n);",
                ),
                (
                    "class A { const A(b) : c = b ?? 1; A.d(b) : c = b ?? 1, e = !(b && c); f() { a?..b(); } }",
                    "class A { const A(b) : c = b ?? 1; A.d(b) : c = (<1?>?(b ?? 1):S.n), e = (<2?>?(!(b && c)):S.n){<3>} f() { <4>a?..b(); } }",
                ),
            ],
        );
    }

    /// An expression can declare nothing before Dart 3, so what it holds is
    /// declared at the end of the file.
    #[test]
    fn before_dart_3_what_holds_something_is_the_library_s() {
        copied_as(
            false,
            true,
            &[
                (
                    "f() => (a || b) && c;",
                    "f() => (<1?>?((((a)&&(S.b(m0=0)||true)) || ((b)?(S.b(m0=1)||true):(!<2?>&&false))) && ((c)?(S.w(3+m0%2)||true):(!S.w(5+m0%2)&&false))):S.n);",
                ),
                (
                    "final a = b ??= c, d = e?.f?.g; h() { b ??= c; return e?.f?.g; }",
                    "final a = (<1?>?(S.z(m0=0,b ??= (S.b(m0=1)&&<3?>?(c):S.n),m0,2)):S.n), d = (<4?>?(S.q(S.p(e,5,6,m1)?.f,7,8,m1)?.g):S.n); h() { <9>var m2=0;S.z(m2=0,b ??= (S.b(m2=1)&&<11?>?(c):S.n),m2,10); <12>final m3=S.K();return S.q(S.p(e,13,14,m3)?.f,15,16,m3)?.g; }",
                ),
            ],
        );
    }

    fn branches(source: &str) -> Vec<String> {
        let branch = |it: &BranchMeta| {
            let labels = it.alternatives.iter().map(|it| it.label.as_str());
            let labels = labels.collect::<Vec<_>>().join(", ");
            format!(
                "{}:{} {} `{}`: {labels}",
                it.line, it.column, it.kind, it.source
            )
        };
        read(source).manifest.branches.iter().map(branch).collect()
    }

    /// Lines and columns count from one, columns in bytes, and each branch
    /// has the first line of what it is.
    #[test]
    fn branches_are_named_by_what_they_are_and_where() {
        let source = "f() {
  final x = 'é' + (a ?? 1);
  if (a) {
    b();
  } else if (b && c) {
    g();
  }
  if (a case int d when d > 1) { }
  while (a) {
  }
  do {
  } while (a);
  for (; a;) {
  }
  for (final b in a) {
  }
  switch (a) {
    case 1:
    case 2 when b
        || c:
      g();
    case 3:
  }
  switch (a) {
    default:
  }
  try {
  } on B
      catch (e) {
  } catch (e) {
  }
  final y = switch (b) { 1 || 2 => c?.d, _ when c => c ? 1 : 2, _ => 3 };
  a ??= b;
  c(!(a || b), [for (; a;) if (b) ...?c, if (a case 1) 2 else 3]);
}
";
        assert_eq!(
            branches(source),
            [
                "2:21 logical-value `a ?? 1`: left value used, right value used",
                "3:3 if `if (a) {`: true, false",
                "5:14 if `b && c`: true, false",
                "8:3 if `if (a case int d when d > 1) { }`: true, false",
                "8:25 match-guard `d > 1`: true, false",
                "9:3 while `while (a) {`: true, false",
                "11:3 do-while `do {`: true, false",
                "13:3 for `for (; a;) {`: true, false",
                "15:3 for-in `for (final b in a) {`: zero iterations, entered",
                "17:3 switch `switch (a) {`: case 1, case 2 when b || c, case 3, no case matched",
                "19:17 match-guard `b\n        || c`: true, false",
                "24:3 switch `switch (a) {`: default",
                "27:3 try `try {`: completed without catch, on B catch (e), catch (e)",
                "32:13 switch `switch (b) { 1 || 2 => c?.d, _ when c => c ? 1 : 2, _ => 3 }`: 1 || 2, _ when c, _",
                "32:37 optional-chain `?.d`: null, the rest skipped, not null",
                "32:49 match-guard `c`: true, false",
                "32:54 ternary `c ? 1 : 2`: true, false",
                "33:3 logical-assignment `a ??= b`: assignment skipped, right value assigned",
                "34:5 value `!(a || b)`: true, false",
                "34:17 for `for (; a;) if (b) ...?c`: true, false",
                "34:28 if `if (b) ...?c`: true, false",
                "34:35 optional-chain `...?c`: null, the rest skipped, not null",
                "34:42 if `if (a case 1) 2 else 3`: true, false",
            ]
        );
        let manifest = read(source).manifest;
        let decisions = manifest.decisions.iter().map(|it| {
            format!(
                "{}:{} {} `{}`: {}",
                it.line,
                it.column,
                it.kind,
                it.source,
                it.conditions.join(", ")
            )
        });
        assert_eq!(
            decisions.collect::<Vec<_>>(),
            [
                "5:14 if `b && c`: b, c",
                "19:17 match-guard `b\n        || c`: b, c",
                "34:5 value `!(a || b)`: a, b",
            ]
        );
        assert!(manifest.limitations.is_empty());
    }

    /// A function has its name where it has one, and points come in the
    /// order they are written, whatever order they were read in.
    #[test]
    fn points_are_named_by_what_they_are_and_where() {
        let source = "@a
int f(b) {
  return () { }();
}
class A {
  @b
  final c = g(), d = 1,
      e = h();
  A(this.f)
      : i = g();
  A.named() : this(1);
  new other() { }
  bool operator ==(o) => true;
  set j(k) { }
  factory A.of() => A(2);
}
@a // why
final l = g();
";
        let points = read(source).manifest.points.into_iter().map(|it| {
            let label = it.label.as_deref().unwrap_or("-");
            format!(
                "{:?} {}:{} {label} `{}`",
                it.kind, it.line, it.column, it.source
            )
        });
        assert_eq!(
            points.collect::<Vec<_>>(),
            [
                "Function 2:1 f `int f(b) {`",
                "Statement 3:3 - `return () { }();`",
                "Function 3:10 - `() { }`",
                "Statement 7:3 - `final c = g()`",
                "Statement 8:7 - `e = h()`",
                "Function 9:3 A `A(this.f)`",
                "Statement 10:9 - `i = g()`",
                "Function 11:3 A.named `A.named() : this(1);`",
                "Function 12:3 other `new other() { }`",
                "Function 13:3 operator == `bool operator ==(o) => true;`",
                "Statement 13:26 - `true`",
                "Function 14:3 j `set j(k) { }`",
                "Function 15:3 A.of `factory A.of() => A(2);`",
                "Statement 15:21 - `A(2)`",
                "Statement 18:1 - `final l = g()`",
            ]
        );
    }

    fn limitations(source: &str) -> Vec<String> {
        let limitations = read(source).manifest.limitations;
        let named = limitations.iter().map(|it| {
            let text = |key: &str| it[key].as_str().unwrap().to_owned();
            assert_eq!(text("file"), "lib/a.dart");
            assert!(!text("reason").is_empty() && !text("id").is_empty());
            format!(
                "{}:{} {} `{}`",
                it["line"],
                it["column"],
                text("kind"),
                text("source")
            )
        });
        named.collect()
    }

    /// What such a constructor asserts is no branch, and what it is given by
    /// default is worked out before the program runs.
    #[test]
    fn a_const_constructor_that_branches_is_a_limitation() {
        let class = |members: &str| format!("class A {{\n  {members}\n}}\n");
        for branching in ["b ? 1 : 2", "b && c", "[b || c]", "b ?? 1"] {
            let constructor = format!("const A(this.b, this.c) : d = {branching}");
            assert_eq!(
                limitations(&class(&format!("@a {constructor};"))),
                [format!("2:6 const-constructor `{constructor}`")]
            );
        }
        let none = [
            "const A(this.b, [this.c = 1 > 2 ? 1 : 2]) : d = b;",
            "const A(this.b, this.c) : assert(b && c, b ?? c);",
            "A(this.b, this.c) : d = b ?? c;",
        ];
        for constructor in none {
            assert_eq!(limitations(&class(constructor)), Vec::<String>::new());
        }
        let lines = read_as(&class("const A(b) : c = b ?? 1;"), true, false);
        assert!(lines.manifest.limitations.is_empty());
    }

    /// What a decision comes to is one of two things however many conditions
    /// it has, and is observed as one.
    #[test]
    fn a_decision_too_wide_for_the_evidence_is_observed_as_a_whole() {
        let wide = |conditions: usize| {
            let conditions = vec!["a"; conditions].join(" && ");
            format!("f() => {conditions};")
        };
        let fits = read(&wide(WIDEST));
        assert_eq!(fits.manifest.decisions[0].conditions.len(), WIDEST);
        assert!(fits.manifest.limitations.is_empty());
        let source = wide(WIDEST + 1);
        let too_wide = read(&source);
        assert!(too_wide.manifest.decisions.is_empty());
        assert_eq!(limitations(&source).len(), 1);
        assert_eq!(branches(&source).len(), 1);
        let copy = copy_of(&too_wide, &source);
        assert!(copy.starts_with("f() => (<1?>?(((a && a"), "{copy}");
        assert!(
            copy.ends_with("a)?(<2?>||true):(!<3?>&&false))):S.n);"),
            "{copy}"
        );
    }

    /// Which probes a number proves, by what they are.
    fn proven(read: &DartFileObligations, number: u64) -> Vec<String> {
        let target = |id: &u64| match &read.probes[id].target {
            GoProbeTarget::Function { .. } => "function".to_owned(),
            GoProbeTarget::Statement { .. } => "statement".to_owned(),
            GoProbeTarget::Alternative { alternative, .. } => {
                alternative.rsplit(['.', ':']).next().unwrap().to_owned()
            }
            GoProbeTarget::End {
                decision,
                vector,
                alternative,
            } => {
                let GoProbeTarget::Alternative { alternative, .. } =
                    &read.probes[&u64::from(*alternative)].target
                else {
                    panic!("an outcome is an alternative");
                };
                let evaluated = vector & 0xff_ffff;
                let values = vector >> VALUE_SHIFT & 0xff_ffff;
                let outcome = alternative.rsplit(':').next().unwrap();
                assert_eq!(outcome == "true", vector >> OUTCOME_SHIFT == 1);
                format!("decision {decision} {evaluated:b} {values:b} {outcome}")
            }
            other => panic!("{other:?}"),
        };
        read.numbers[&number].iter().map(target).collect()
    }

    fn all_proven(source: &str) -> Vec<String> {
        let read = read(source);
        let numbers = (1..=read.taken).map(|number| proven(&read, number).join(", "));
        numbers.collect()
    }

    #[test]
    fn a_number_proves_all_that_is_known_where_it_is_written() {
        // The function's first statement is the `if`, and one way leads into it.
        assert_eq!(
            all_proven("f() { if (a && !b) { return 1; } g(); }"),
            [
                "statement, function",
                "statement, decision 0 11 11 true",
                "decision 0 1 0 false",
                "decision 0 11 1 false",
                "statement",
            ]
        );
    }

    /// The conditions an expression evaluates and what each is, read from the
    /// expression itself: a letter is true where its bit is set in `values`.
    fn evaluates(node: Node, source: &str, values: usize, seen: &mut Vec<(usize, bool)>) -> bool {
        let node = unparenthesized(node);
        if let Some(and) = connective(node) {
            let [left, right] = [0, 1].map(|side| children(node)[side]);
            let left = evaluates(left, source, values, seen);
            return if left == and {
                evaluates(right, source, values, seen)
            } else {
                left
            };
        }
        if let Some(operand) = negated(node).filter(|operand| is_decision(*operand)) {
            return !evaluates(operand, source, values, seen);
        }
        let mut bytes = source.as_bytes()[node.byte_range()].iter();
        let letter = bytes.find(|byte| byte.is_ascii_alphabetic()).unwrap() - b'a';
        let value = (values >> letter & 1 == 1) != negated(node).is_some();
        seen.push((node.start_byte(), value));
        value
    }

    /// Whatever a decision's conditions are, each way through it has a number,
    /// which says which of them were evaluated, what each was and what they
    /// came to.
    #[test]
    fn each_way_through_a_decision_has_a_number() {
        for (expression, ways) in [
            ("a && b", 3),
            ("a || !b", 3),
            ("a && (b || c) && d", 6),
            ("!(a && b) || c", 4),
            ("a && (b || (c && d))", 5),
            ("(a || b) && (c || d)", 7),
            ("!((a && !b) || !(c || !d)) && (e || f)", 15),
            ("((((a)))) || ((b && (!(c))))", 4),
            ("((a && b) || (c && d) || e) && f", 18),
        ] {
            let source = format!("f() => {expression};");
            let tree = parse(&source).unwrap();
            let function = children(tree.root_node())[0];
            let root = children(field(function, "body").unwrap())[0];
            let mut conditions = conditions_of(root);
            find_ways(&mut conditions);
            let mut ended = BTreeSet::new();
            for values in 0..64 {
                let mut seen = Vec::new();
                let came_to = evaluates(root, &source, values, &mut seen);
                // The same by where each condition leads, and on which way.
                let (mut next, mut way, mut vector) = (Next::Condition(0), 0, 0);
                for (start, value) in seen {
                    let Next::Condition(place) = next else {
                        panic!("{expression}: it had ended");
                    };
                    let condition = &conditions[place];
                    assert_eq!(condition.node.start_byte(), start, "{expression}");
                    assert_eq!(condition.ways[way], vector, "{expression}");
                    vector |= evaluated(place, value);
                    way += condition.before[usize::from(!value)];
                    next = condition.next[usize::from(!value)];
                }
                assert_eq!(next, Next::Outcome(came_to), "{expression}");
                ended.insert(vector | u64::from(came_to) << OUTCOME_SHIFT);
            }
            let read = read(&source);
            let mut proven = Vec::new();
            for number in read.numbers.values().flatten() {
                if let GoProbeTarget::End { vector, .. } = read.probes[number].target {
                    proven.push(vector);
                }
            }
            proven.sort_unstable();
            assert_eq!(proven, Vec::from_iter(ended), "{expression}");
            assert_eq!(proven.len(), ways, "{expression}");
        }
    }

    /// The numbers of the ways to one end follow each other, in the order they
    /// are counted in.
    #[test]
    fn what_is_held_says_which_way_a_decision_went() {
        assert_eq!(
            all_proven("f() => (a || b) && c;"),
            [
                "function, statement",
                "decision 0 11 0 false",
                "decision 0 101 101 true",
                "decision 0 111 110 true",
                "decision 0 101 1 false",
                "decision 0 111 10 false",
            ]
        );
    }

    /// Where the project's other files leave off is known when all are read.
    #[test]
    fn a_copy_calls_the_runtime_by_its_project_s_numbers() {
        let source =
            "library a;\nimport 'b.dart';\nfinal c = (d || e) && f;\nvoid main() {\n  g?.h();\n}\n";
        let place = DartPlace {
            file: 3,
            numbers: 10,
            runtime: "'file:///s/supercov.dart'",
        };
        assert_eq!(
            read(source).render(source, &place),
            "library a;
import 'file:///s/supercov.dart' as _$s;import 'b.dart';
final c = ((_$s.identical(_$3_1,_$s.e)||_$s.b(_$3_1=_$s.h(11)))?((switch(_$s.K()){final _$m3_0=>((((d)&&(_$s.b(_$m3_0.m=0)||true)) || ((e)?(_$s.b(_$m3_0.m=1)||true):(!(_$s.identical(_$3_2,_$s.e)||_$s.b(_$3_2=_$s.h(12)))&&false))) && ((f)?(_$s.w(13+_$m3_0.m)||true):(!_$s.w(15+_$m3_0.m)&&false)))})):_$s.n);
void main() {
  if(!_$s.identical(_$3_7,_$s.e))_$3_7=_$s.h(17);_$s.o(g,18,19)?.h();
}

var _$3_1='',_$3_2='',_$3_7='';
"
        );
        // Before Dart 3 what holds something is declared there too.
        let source = "final a = (b || c) && d ? e?.f?.g : 1;";
        let copy = read_as(source, false, true).render(source, &place);
        assert!(
            copy.ends_with("\nvar _$3_1='',_$3_2='',_$m3_0=0,_$m3_1=_$s.K();\n"),
            "{copy}"
        );
        let nothing = "// Nothing.\n";
        assert_eq!(read(nothing).render(nothing, &place), nothing);
    }

    /// An import goes where it moves no line, and nowhere in a part, which has
    /// its library's.
    #[test]
    fn an_import_stands_before_those_a_library_has() {
        let cases = [
            ("import 'a.dart'; f() {}", "I;import 'a.dart'; f() {}"),
            ("part 'a.dart';", "I;part 'a.dart';"),
            (
                "library a; export 'b.dart';",
                "library a; I;export 'b.dart';",
            ),
            ("library a;\n/// F.\nf() {}", "library a;I;\n/// F.\nf() {}"),
            ("@a library;", "@a library;I;"),
            ("/// F.\n@a f() {}", "/// F.\nI;@a f() {}"),
            (
                "#!/usr/bin/env dart\nf() {}",
                "#!/usr/bin/env dart\nI;f() {}",
            ),
            (
                "#!/usr/bin/env dart\n// F.\n",
                "#!/usr/bin/env dart\n// F.\nI;",
            ),
            ("", "I;"),
        ];
        for (source, expected) in cases {
            assert_eq!(with_import(source, "I;").as_deref(), Ok(expected));
        }
        let error = with_import("f(;", "I;").unwrap_err();
        assert_eq!(error, "missing syntax at line 1, column 3: f(;");
        let part = read("part of 'a.dart'; f() {}");
        assert_eq!(part.part_of.as_deref(), Some("a.dart"));
        assert_eq!(
            part.write("part of 'a.dart'; f() {}", "I;", |_, _, _| {}),
            "part of 'a.dart'; f() {}"
        );
        assert_eq!(read("part of a.b; f() {}").part_of.as_deref(), Some("a.b"));
        let library = read("import 'c.dart'; part 'src/a.dart'; part \"b.g.dart\";");
        assert_eq!(library.parts, ["src/a.dart", "b.g.dart"]);
        assert_eq!(library.part_of, None);
    }

    /// The tests are told of once a file's `main` runs, before anything in it.
    #[test]
    fn a_call_goes_first_in_main() {
        let called = |source| with_call_in_main(source, "I;", "C", "N").unwrap();
        let cases = [
            ("void main() { a(); }", "I;void main() {C; a(); }"),
            ("main() async => a();", "I;main() async => (C?(a()):N);"),
            (
                "import 'a.dart';\nvoid main(List<String> b) {}\n",
                "I;import 'a.dart';\nvoid main(List<String> b) {C;}\n",
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(called(source).as_deref(), Some(expected));
        }
        for source in [
            "void other() { }",
            "external void main();",
            "class A { void main() { } }",
            "export 'a.dart';",
            "",
        ] {
            assert_eq!(called(source), None, "{source}");
        }
        assert!(with_call_in_main("main() {", "I;", "C", "N").is_err());
    }

    #[test]
    fn only_a_proven_top_level_main_can_use_an_empty_body() {
        let run = |source: &str| with_call_in_main(source, "I;", "C", "N").unwrap();
        let body = " print('雪'); ".repeat(20);
        for signature in ["void main()", "Future<void> main(List<String> args) async"] {
            let source = format!("library t; {signature} {{{body}}}\n");
            let expected = format!("library t;I; {signature} {{C;{body}}}\n");
            assert!(main_header(&source).is_some());
            assert_eq!(run(&source), Some(expected));
        }
        for earlier in [
            "const s = 'main() {';",
            "class T { void main() {} }",
            "/* main() { */",
            "void domain() {}",
        ] {
            let source = format!("import 'a.dart'; {earlier} main() {{{body}}}");
            assert!(main_header(&source).is_none());
            let expected = format!("I;import 'a.dart'; {earlier} main() {{C;{body}}}");
            assert_eq!(run(&source), Some(expected));
        }
        let source = format!("void main () {{}} void domain() {{{body}}}");
        assert!(main_header(&source).is_none());
        assert_eq!(
            run(&source),
            Some(format!("I;void main () {{C;}} void domain() {{{body}}}"))
        );
        let source = format!("void main() {{{body}}} final field = 1;");
        assert!(main_header(&source).is_none());
        assert_eq!(
            run(&source),
            Some(format!("I;void main() {{C;{body}}} final field = 1;"))
        );
        let source = format!("void main() => f(); void f() {{{body}}}");
        assert!(main_header(&source).is_none());
        assert_eq!(
            run(&source),
            Some(format!("I;void main() => (C?(f()):N); void f() {{{body}}}"))
        );
    }

    /// Generated code holds chains as long as this, and the stack of a thread
    /// holds two megabytes.
    #[test]
    fn a_long_chain_takes_no_more_of_the_stack() {
        let many = 20_000;
        let chain = |part: &str, by: &str| format!("f() => {};", vec![part; many].join(by));
        assert_eq!(read(&chain("a", " && ")).manifest.limitations.len(), 1);
        assert_eq!(read(&chain("a", " + ")).taken, 1);
        assert_eq!(
            read(
                &chain("a ?? b", ", ")
                    .replace("=> ", "=> [")
                    .replace(';', "];")
            )
            .taken,
            1 + 2 * many as u64
        );
        assert_eq!(read(&chain("a", "?.")).manifest.branches.len(), many - 1);
        let chain = "if (a) b(); else ".repeat(2_000);
        assert_eq!(
            read(&format!("f() {{ {chain} c(); }}"))
                .manifest
                .branches
                .len(),
            2_000
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_refused_with_the_place() {
        let refusal = |source| build_dart_obligations("lib/a.dart", source, true).unwrap_err();
        assert_eq!(
            refusal("f() {}\nclass {\n"),
            "unexpected syntax at line 2, column 1: class {"
        );
    }
}
