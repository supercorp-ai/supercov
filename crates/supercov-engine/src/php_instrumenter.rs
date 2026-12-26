//! Supercov-owned PHP parsing, obligation discovery and probe placement.
//!
//! PHP measures no coverage by itself. PCOV and Xdebug do, as extensions a
//! project has to install, and they see lines or the engine's own branches,
//! never which test reached one or what a condition's operands came to. So
//! Supercov reads the source, and runs a copy of it that writes down what it
//! reached.
//!
//! A probe is one write into an array, under a number. A number may prove
//! several obligations at once: the first statement of a function's body
//! proves the function entered, and the first one of an `if`'s body that its
//! condition held, so neither costs a write of its own. Which obligations a
//! number proves is known here and nowhere in the program that runs.
//!
//! PHP source is bytes, in no encoding PHP asks about. Every place here is an
//! offset into them, and what is written is bytes too. Nothing inserted holds
//! a line break, so every line PHP reports is the author's.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use mago_database::file::FileId;
use mago_span::{HasSpan, Span};
use mago_syntax::ast::{
    Access, ArrowFunction, AssignmentOperator, Binary, BinaryOperator, Block, Call,
    ClassLikeMember, ClosingTag, Closure, CompositeString, Conditional, Construct, DeclareBody,
    Expression, For, ForBody, Foreach, ForeachBody, FunctionLikeParameterList, If, IfBody,
    InlineKind, Literal, Match, MatchArm, MethodBody, NamespaceBody, Node, Program, Property,
    PropertyHookBody, PropertyHookConcreteBody, PropertyHookList, Return, Statement, StringPart,
    Switch, SwitchBody, SwitchCase, Terminator, TriviaKind, Try, UnaryPrefixOperator, While,
    WhileBody,
};
use mago_syntax::parser::parse_file_content_with_settings;
use mago_syntax::settings::{LexerSettings, ParserSettings};
use serde::{Deserialize, Serialize};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};
use crate::go_instrumenter::{GoProbe, GoProbeTarget, stable_obligation_id};

/// Why a file carries no obligations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhpRefusal {
    /// The parser refuses it.
    Syntax(String),
    /// It opens PHP with `<?`, which is code or text by a setting of PHP's.
    ShortTags { line: usize },
}

impl std::fmt::Display for PhpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(detail) => write!(f, "{detail}"),
            Self::ShortTags { line } => write!(
                f,
                "line {line} opens PHP with `<?`, which PHP reads as code or as text by its short_open_tag setting"
            ),
        }
    }
}

/// Widest decision whose vector the evidence can hold.
const WIDEST: usize = 24;

/// Where a packed vector holds its values and its outcome: the conditions
/// evaluated take the bits below the values.
const VALUE_SHIFT: u32 = 24;
const OUTCOME_SHIFT: u32 = 48;

/// The numbers of a decision with a condition several paths reach: `c` of
/// `(a || b) && c` follows a true `a` and a true `b`, and its value does not
/// say which. Each condition's value is a digit in base three, none, true or
/// false, and the number written is what they add up to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhpRange {
    /// The number of a decision with no condition evaluated and false.
    pub start: u64,
    pub conditions: u8,
    pub decision: u32,
    /// The probes of its outcomes, true and false.
    pub arms: [u64; 2],
}

impl PhpRange {
    /// Past the last number: a sum of digits, for each of the two outcomes.
    pub fn end(&self) -> u64 {
        self.start + 2 * 3_u64.pow(self.conditions.into())
    }

    /// The packed vector a number of this range stands for.
    pub fn vector(&self, number: u64) -> u64 {
        let digits = 3_u64.pow(self.conditions.into());
        let outcome = (number - self.start) / digits;
        let mut rest = (number - self.start) % digits;
        let mut vector = outcome << OUTCOME_SHIFT;
        for condition in 0..self.conditions {
            vector |= match rest % 3 {
                0 => 0,
                1 => 1 << condition | 1 << (u32::from(condition) + VALUE_SHIFT),
                _ => 1 << condition,
            };
            rest /= 3;
        }
        vector
    }

    /// The probe of the outcome that number stands for.
    pub fn arm(&self, number: u64) -> u64 {
        self.arms[usize::from(self.vector(number) >> OUTCOME_SHIFT == 0)]
    }
}

/// One file's obligations, and how to write the copy of it that observes
/// them. Numbers, probes and decisions count from the file's own start: where
/// a project's other files leave off is known when all are read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhpFileObligations {
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    /// The probes each number proves.
    pub numbers: BTreeMap<u64, Vec<u64>>,
    /// How many numbers the file takes, those of `ranges` apart.
    pub taken: u64,
    pub ranges: Vec<PhpRange>,
    /// How many numbers `ranges` take.
    pub taken_by_ranges: u64,
    edits: Vec<Edit>,
    /// How many times each function's body writes, by the function's place.
    writes: Vec<usize>,
    header: Option<Header>,
}

/// Where the runtime is loaded: after what PHP wants first in a file, its
/// `declare`s and its namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Header {
    at: usize,
    before: HeaderBefore,
}

/// What stands before the header, for what has to go between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum HeaderBefore {
    /// A statement's end, or a brace.
    Code,
    /// `<?php`, which a space has to follow.
    OpeningTag,
    /// A statement that a `?>` ends.
    ClosingTag,
    /// Text: the file's first PHP is a `<?=`.
    Text,
}

/// Part of what is inserted. A number is written when it is known where the
/// project's other files leave off, and a write when it is known how many
/// others its function has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Piece {
    Text(Cow<'static, str>),
    /// Writes a number.
    Hit {
        function: usize,
        number: u64,
    },
    /// Writes a number of a range, with what the local of another number has
    /// added up. Those have an array of their own.
    Sum {
        number: u64,
        local: Option<u64>,
    },
    /// A number, as an argument.
    Number(u64),
    /// A local variable, named after a number nothing else of the project
    /// has: a file included in the middle of another's function shares its
    /// variables.
    Local(u64),
    /// Where a function takes a reference to the array, if it writes more
    /// than once.
    Reference(usize),
}

/// Where among the insertions of one offset this one goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Side {
    /// After an expression that ends here, the innermost first.
    After,
    /// Ends the statement a `?>` ended, or is the body of one with nothing
    /// before its `?>`.
    Ending,
    /// After a statement that ends here, the innermost first.
    Behind,
    /// Between.
    Here,
    /// Before what begins here, the outermost first.
    Before,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Edit {
    at: usize,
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

/// What a function's body is to its probes.
#[derive(Debug, Clone, Copy)]
struct Function {
    /// Whether it returns by reference, when what it returns has to stay a
    /// variable.
    by_reference: bool,
    /// Whether it is the file itself, whose variables outlive it.
    file: bool,
    writes: usize,
}

/// A `try` whose block is being read, for the ways out of it that are not an
/// exception.
struct Attempt {
    number: u64,
    /// How many loops and switches were around it.
    loops: usize,
    /// Whether some way out writes its number.
    left: bool,
    /// The labels a `goto` can jump to without leaving it.
    labels: Vec<Vec<u8>>,
}

/// What a loop, an `if` or an `else` runs.
#[derive(Clone, Copy)]
enum Body<'b, 'arena> {
    Statement(&'b Statement<'arena>),
    /// `if (…): … endif;`
    Colon(Span, &'b [Statement<'arena>]),
}

impl<'b, 'arena> Body<'b, 'arena> {
    fn statements(self) -> &'b [Statement<'arena>] {
        match self {
            Self::Statement(Statement::Block(block)) => block.statements.as_slice(),
            Self::Statement(statement) => std::slice::from_ref(statement),
            Self::Colon(_, statements) => statements,
        }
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

/// An expression still to be read.
#[derive(Clone, Copy)]
struct Task<'b, 'arena> {
    node: Node<'b, 'arena>,
    /// Whether PHP reads it without a warning for what is not there:
    /// `isset`, `empty`, the left of `??`.
    quiet: bool,
    /// Whether nothing reads its value, so `a && b()` is an `if`.
    discarded: bool,
}

impl<'b, 'arena> Task<'b, 'arena> {
    fn of(expression: &'b Expression<'arena>) -> Self {
        Self {
            node: Node::Expression(expression),
            quiet: false,
            discarded: false,
        }
    }

    fn quiet(expression: &'b Expression<'arena>) -> Self {
        Self {
            quiet: true,
            ..Self::of(expression)
        }
    }
}

/// Where a condition's value leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Condition(usize),
    Outcome(bool),
}

struct Condition<'b, 'arena> {
    expression: &'b Expression<'arena>,
    /// Where it leads when true, and when false.
    next: [Next; 2],
}

struct Collector<'s> {
    file: &'s str,
    source: &'s [u8],
    /// Where each line begins.
    lines: Vec<usize>,
    /// Whether branches are measured: unless the run left them out
    /// (`--metric lines`), when only statements and functions are probed.
    branches_measured: bool,
    points: Vec<PointMeta>,
    branches: Vec<BranchMeta>,
    decisions: Vec<DecisionMeta>,
    limitations: Vec<serde_json::Value>,
    probes: BTreeMap<u64, GoProbe>,
    numbers: BTreeMap<u64, Vec<u64>>,
    taken: u64,
    ranges: Vec<PhpRange>,
    taken_by_ranges: u64,
    edits: Vec<Edit>,
    /// Where each `//` and `#` comment begins.
    comments: Vec<usize>,
    /// The `?>`s that a `;` has to go before, since something else does.
    ended: BTreeSet<usize>,
    functions: Vec<Function>,
    /// The number of each statement asked about, by where it begins.
    statements: HashMap<usize, u64>,
    attempts: Vec<Attempt>,
    loops: usize,
    short_tag: Option<usize>,
}

/// Reads a file, in which `<?` alone opens no PHP.
pub(crate) fn parse<'arena>(
    arena: &'arena bumpalo::Bump,
    file: &str,
    source: &[u8],
) -> &'arena Program<'arena> {
    let lexer = LexerSettings {
        enable_short_tags: false,
    };
    let settings = ParserSettings { lexer };
    parse_file_content_with_settings(arena, FileId::new(file.as_bytes()), source, settings)
}

/// Where a node begins and ends.
pub(crate) fn range(node: &impl HasSpan) -> (usize, usize) {
    let span = node.span();
    (span.start.offset as usize, span.end.offset as usize)
}

/// Whether a statement does something as the code runs, so a test can reach
/// it or not.
fn executable(statement: &Statement) -> bool {
    !matches!(
        statement,
        Statement::OpeningTag(_)
            | Statement::ClosingTag(_)
            | Statement::Inline(_)
            | Statement::Namespace(_)
            | Statement::Use(_)
            | Statement::Class(_)
            | Statement::Interface(_)
            | Statement::Trait(_)
            | Statement::Enum(_)
            | Statement::Block(_)
            | Statement::Function(_)
            | Statement::Declare(_)
            | Statement::Label(_)
            | Statement::HaltCompiler(_)
            | Statement::Noop(_)
    )
}

/// The first of `statements` that is more than a `;`.
fn first_of<'b, 'arena>(statements: &'b [Statement<'arena>]) -> Option<&'b Statement<'arena>> {
    statements
        .iter()
        .find(|statement| !matches!(statement, Statement::Noop(_)))
}

fn unparenthesized<'b, 'arena>(mut expression: &'b Expression<'arena>) -> &'b Expression<'arena> {
    while let Expression::Parenthesized(inner) = expression {
        expression = inner.expression;
    }
    expression
}

/// Whether control never comes back from it.
fn never_returns(expression: &Expression) -> bool {
    matches!(
        unparenthesized(expression),
        Expression::Throw(_) | Expression::Construct(Construct::Exit(_) | Construct::Die(_))
    )
}

/// Whether control never falls out of the end of these statements.
fn leaves(statements: &[Statement]) -> bool {
    let last = statements
        .iter()
        .rev()
        .find(|statement| !matches!(statement, Statement::Noop(_)));
    match last {
        Some(
            Statement::Return(_)
            | Statement::Continue(_)
            | Statement::Break(_)
            | Statement::Goto(_),
        ) => true,
        Some(Statement::Expression(statement)) => never_returns(statement.expression),
        Some(Statement::Block(block)) => leaves(block.statements.as_slice()),
        _ => false,
    }
}

/// The operator of a decision: whether it is an "and".
fn connective(binary: &Binary) -> Option<bool> {
    match binary.operator {
        BinaryOperator::And(_) | BinaryOperator::LowAnd(_) => Some(true),
        BinaryOperator::Or(_) | BinaryOperator::LowOr(_) => Some(false),
        _ => None,
    }
}

/// Whether an expression is a decision of two conditions or more: an "and" or
/// an "or", in parentheses or negated or not.
fn is_decision(mut expression: &Expression) -> bool {
    loop {
        match unparenthesized(expression) {
            Expression::Binary(binary) => return connective(binary).is_some(),
            Expression::UnaryPrefix(unary)
                if matches!(unary.operator, UnaryPrefixOperator::Not(_)) =>
            {
                expression = unary.operand;
            }
            _ => return false,
        }
    }
}

/// The conditions of a decision in the order they are evaluated, and where
/// each one's two values lead.
///
/// Read from the last to the first, without recursion: where the left side of
/// an "and" leads when true is the first condition of its right side, and a
/// generated chain of a thousand operands is as deep a tree.
fn conditions_of<'b, 'arena>(root: &'b Expression<'arena>) -> Vec<Condition<'b, 'arena>> {
    enum Step<'b, 'arena> {
        Read(&'b Expression<'arena>, [Next; 2]),
        /// The left side, once the right one is read.
        Left(&'b Expression<'arena>, bool, [Next; 2]),
    }
    let outcomes = [Next::Outcome(true), Next::Outcome(false)];
    let mut steps = vec![Step::Read(root, outcomes)];
    let mut backwards = Vec::<Condition>::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Left(left, and, [yes, no]) => {
                let right = Next::Condition(backwards.len() - 1);
                let next = if and { [right, no] } else { [yes, right] };
                steps.push(Step::Read(left, next));
            }
            Step::Read(expression, next) => match unparenthesized(expression) {
                Expression::Binary(binary) if connective(binary).is_some() => {
                    let and = connective(binary) == Some(true);
                    steps.push(Step::Left(binary.lhs, and, next));
                    steps.push(Step::Read(binary.rhs, next));
                }
                Expression::UnaryPrefix(unary)
                    if matches!(unary.operator, UnaryPrefixOperator::Not(_)) =>
                {
                    steps.push(Step::Read(unary.operand, [next[1], next[0]]));
                }
                condition => backwards.push(Condition {
                    expression: condition,
                    next,
                }),
            },
        }
    }
    let last = backwards.len() - 1;
    backwards.reverse();
    for condition in &mut backwards {
        for next in &mut condition.next {
            if let Next::Condition(place) = next {
                *place = last - *place;
            }
        }
    }
    backwards
}

/// The vector each condition ends the decision with, when it is true and when
/// it is false: `None` where the decision goes on. `None` altogether for a
/// decision with a condition several paths reach.
fn decision_ends(conditions: &[Condition]) -> Option<Vec<[Option<u64>; 2]>> {
    let mut reached = vec![None::<u64>; conditions.len()];
    reached[0] = Some(0);
    let mut ends = Vec::with_capacity(conditions.len());
    for (place, condition) in conditions.iter().enumerate() {
        // Every condition follows some other, or is the first.
        let before = reached[place]?;
        let mut end = [None; 2];
        for (side, next) in condition.next.iter().enumerate() {
            let value = u64::from(side == 0);
            let vector = before | 1 << place | value << (place as u32 + VALUE_SHIFT);
            match next {
                Next::Outcome(outcome) => {
                    end[side] = Some(vector | u64::from(*outcome) << OUTCOME_SHIFT);
                }
                Next::Condition(to) if reached[*to].is_some() => return None,
                Next::Condition(to) => reached[*to] = Some(vector),
            }
        }
        ends.push(end);
    }
    Some(ends)
}

/// The labels for `goto` in a block. None of a function in it: a `goto` stays
/// in its own.
fn labels(block: &Block) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    let mut nodes = vec![Node::Block(block)];
    while let Some(node) = nodes.pop() {
        match node {
            Node::Label(label) => found.push(label.name.value.to_vec()),
            Node::Expression(_) | Node::Function(_) | Node::Class(_) => {}
            other => other.visit_children(|child| nodes.push(child)),
        }
    }
    found
}

/// Whether a condition is written as a value, so it can go one way only.
fn is_constant(expression: &Expression) -> bool {
    matches!(unparenthesized(expression), Expression::Literal(_))
}

/// Whether a call is of PHP's function `name`, however it is written.
fn calls(function: &Expression, name: &[u8]) -> bool {
    let Expression::Identifier(identifier) = function else {
        return false;
    };
    let written = identifier.value();
    written
        .strip_prefix(b"\\")
        .unwrap_or(written)
        .eq_ignore_ascii_case(name)
}

impl<'s> Collector<'s> {
    fn new(file: &'s str, source: &'s [u8], branches_measured: bool) -> Self {
        let lines = std::iter::once(0)
            .chain(memchr::memchr_iter(b'\n', source).map(|at| at + 1))
            .collect();
        Self {
            file,
            source,
            lines,
            branches_measured,
            points: Vec::new(),
            branches: Vec::new(),
            decisions: Vec::new(),
            limitations: Vec::new(),
            probes: BTreeMap::new(),
            numbers: BTreeMap::new(),
            taken: 0,
            ranges: Vec::new(),
            taken_by_ranges: 0,
            edits: Vec::new(),
            comments: Vec::new(),
            ended: BTreeSet::new(),
            functions: Vec::new(),
            statements: HashMap::new(),
            attempts: Vec::new(),
            loops: 0,
            short_tag: None,
        }
    }

    /// Line and column, both from one, the column in bytes.
    fn position(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|start| *start <= at);
        (line, at - self.lines[line - 1] + 1)
    }

    /// The first line of what is written there.
    fn text(&self, (start, end): (usize, usize)) -> String {
        let written = &self.source[start..end];
        let line = written.split(|byte| *byte == b'\n').next();
        String::from_utf8_lossy(line.unwrap_or_default())
            .trim()
            .to_owned()
    }

    fn id(&self, kind: &str, (start, end): (usize, usize)) -> String {
        stable_obligation_id("php", self.file, kind, start, end)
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

    // Numbers and what they prove.

    fn number(&mut self) -> u64 {
        self.taken += 1;
        self.taken
    }

    /// The number a statement writes before it runs.
    fn number_of(&mut self, statement: &Statement) -> u64 {
        let start = range(statement).0;
        if let Some(number) = self.statements.get(&start) {
            return *number;
        }
        let number = self.number();
        self.statements.insert(start, number);
        number
    }

    fn probe(&mut self, target: GoProbeTarget, at: usize) -> u64 {
        let id = self.probes.len() as u64 + 1;
        self.probes.insert(id, GoProbe { id, target, at });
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

    fn hit(&mut self, function: usize, number: u64) -> Piece {
        self.functions[function].writes += 1;
        Piece::Hit { function, number }
    }

    /// Puts text around an expression. Of two around the same, the one made
    /// first is outside.
    fn wrap(&mut self, around: (usize, usize), before: Vec<Piece>, after: Vec<Piece>) {
        self.surround(around, before, Side::After, after);
    }

    /// `wrap` for a statement, or several.
    fn enclose(&mut self, around: (usize, usize), before: Vec<Piece>, after: Vec<Piece>) {
        self.surround(around, before, Side::Behind, after);
    }

    fn surround(
        &mut self,
        (start, end): (usize, usize),
        before: Vec<Piece>,
        behind: Side,
        after: Vec<Piece>,
    ) {
        let order = self.edits.len() as i64;
        let edits = [
            (start, Side::Before, -(end as i64), order, before),
            (end, behind, -(start as i64), -order, after),
        ];
        self.edits.extend(
            edits
                .into_iter()
                .filter(|(_, _, _, _, pieces)| !pieces.is_empty())
                .map(|(at, side, other, order, pieces)| Edit {
                    at,
                    side,
                    other,
                    order,
                    pieces,
                }),
        );
    }

    fn insert(&mut self, at: usize, side: Side, pieces: Vec<Piece>) {
        let order = self.edits.len() as i64;
        self.edits.push(Edit {
            at,
            side,
            other: 0,
            order,
            pieces,
        });
    }

    /// Writes `number` before `expression` is evaluated.
    fn before_value(&mut self, expression: &Expression, function: usize, number: u64) {
        let hit = self.hit(function, number);
        self.wrap(
            range(expression),
            vec![text("(("), hit, text(")?(")],
            vec![text("):0)")],
        );
    }

    /// Where a statement ends for text that is to follow it, and whether a `;`
    /// has to end it there: a `?>` ends a statement too, and after one PHP is
    /// text.
    fn end_of(&self, statement: &Statement) -> (usize, bool) {
        let mut statement = statement;
        let terminator = loop {
            statement = match statement {
                Statement::ClosingTag(tag) => return (self.before_tag(tag), false),
                Statement::If(node) => match &node.body {
                    IfBody::ColonDelimited(body) => break &body.terminator,
                    IfBody::Statement(body) => {
                        match (&body.else_clause, body.else_if_clauses.last()) {
                            (Some(clause), _) => clause.statement,
                            (None, Some(clause)) => clause.statement,
                            (None, None) => body.statement,
                        }
                    }
                },
                Statement::While(node) => match &node.body {
                    WhileBody::ColonDelimited(body) => break &body.terminator,
                    WhileBody::Statement(body) => body,
                },
                Statement::For(node) => match &node.body {
                    ForBody::ColonDelimited(body) => break &body.terminator,
                    ForBody::Statement(body) => body,
                },
                Statement::Foreach(node) => match &node.body {
                    ForeachBody::ColonDelimited(body) => break &body.terminator,
                    ForeachBody::Statement(body) => body,
                },
                Statement::Declare(node) => match &node.body {
                    DeclareBody::ColonDelimited(body) => break &body.terminator,
                    DeclareBody::Statement(body) => body,
                },
                Statement::Switch(node) => match &node.body {
                    SwitchBody::ColonDelimited(body) => break &body.terminator,
                    SwitchBody::BraceDelimited(_) => return (range(node).1, false),
                },
                Statement::DoWhile(node) => break &node.terminator,
                Statement::Constant(node) => break &node.terminator,
                Statement::Goto(node) => break &node.terminator,
                Statement::Continue(node) => break &node.terminator,
                Statement::Break(node) => break &node.terminator,
                Statement::Return(node) => break &node.terminator,
                Statement::Expression(node) => break &node.terminator,
                Statement::Echo(node) => break &node.terminator,
                Statement::Global(node) => break &node.terminator,
                Statement::Static(node) => break &node.terminator,
                Statement::Unset(node) => break &node.terminator,
                other => return (range(other).1, false),
            };
        };
        self.after(terminator)
    }

    /// Where text goes to follow what a terminator ends, and whether a `;` has to
    /// be put there for it.
    fn after(&self, terminator: &Terminator) -> (usize, bool) {
        match terminator {
            Terminator::ClosingTag(tag) | Terminator::TagPair(tag, _) => {
                (self.before_tag(tag), true)
            }
            ending => (range(ending).1, false),
        }
    }

    /// Where code goes that a `?>` is to follow: a `//` comment ends there too,
    /// and what is put behind one is part of it.
    fn before_tag(&self, tag: &ClosingTag) -> usize {
        let at = range(tag).0;
        let comments = self.comments.partition_point(|start| *start < at);
        match self.comments[..comments].last() {
            Some(start)
                if !self.source[*start..at]
                    .iter()
                    .any(|byte| b"\r\n".contains(byte)) =>
            {
                *start
            }
            _ => at,
        }
    }

    /// Where a statement begins and ends, with a `;` in front of the `?>`
    /// that ended it if something is to follow.
    fn extent(&mut self, statement: &Statement) -> (usize, usize) {
        let (end, unended) = self.end_of(statement);
        if unended && self.ended.insert(end) {
            self.insert(end, Side::Ending, vec![text(";")]);
        }
        (range(statement).0, end)
    }

    // Statements.

    fn read(&mut self, statements: &[Statement], function: usize) {
        for (place, statement) in statements.iter().enumerate() {
            if executable(statement) {
                let number = self.number_of(statement);
                self.point(range(statement), PointKind::Statement, None, number);
                // `<?= $x ?>` is a statement with no room before it.
                if let Statement::EchoTag(tag) = statement {
                    self.before_value(tag.values.nodes[0], function, number);
                } else {
                    let hit = self.hit(function, number);
                    let around = (range(statement).0, self.end_of(statement).0);
                    self.enclose(around, vec![hit, text(";")], Vec::new());
                }
            }
            let next = statements.get(place + 1).filter(|next| executable(next));
            self.statement(statement, function, next);
        }
    }

    /// Reads one statement. `next` runs right after it, if it is one that a
    /// probe can be put before.
    fn statement(&mut self, statement: &Statement, function: usize, next: Option<&Statement>) {
        match statement {
            Statement::Namespace(node) => match &node.body {
                NamespaceBody::Implicit(body) => self.read(body.statements.as_slice(), function),
                NamespaceBody::BraceDelimited(body) => {
                    self.read(body.statements.as_slice(), function)
                }
            },
            Statement::Block(node) => self.read(node.statements.as_slice(), function),
            Statement::Declare(node) => match &node.body {
                // `declare(strict_types=1);`
                DeclareBody::Statement(Statement::Noop(_) | Statement::ClosingTag(_)) => {}
                DeclareBody::Statement(body) => {
                    self.body(Body::Statement(body), function, Vec::new(), false);
                }
                DeclareBody::ColonDelimited(body) => {
                    self.read(body.statements.as_slice(), function)
                }
            },
            Statement::Inline(node) => {
                if node.kind == InlineKind::Text && self.short_tag.is_none() {
                    let start = range(node).0;
                    self.short_tag = short_tag(node.value).map(|at| start + at);
                }
            }
            Statement::Function(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                self.parameters(&node.parameter_list);
                let name = String::from_utf8_lossy(node.name.value).into_owned();
                self.function(
                    range(node),
                    Some(name),
                    &node.body,
                    node.ampersand.is_some(),
                );
            }
            Statement::Class(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                self.members(node.members.as_slice());
            }
            Statement::Interface(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                self.members(node.members.as_slice());
            }
            Statement::Trait(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                self.members(node.members.as_slice());
            }
            Statement::Enum(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                self.members(node.members.as_slice());
            }
            // Both hold what PHP works out before the code runs.
            Statement::Constant(_) | Statement::Static(_) => {
                self.constants([Node::Statement(statement)]);
            }
            Statement::If(node) => self.conditional(node, function, next),
            Statement::While(node) => self.while_loop(node, function),
            Statement::DoWhile(node) => {
                self.loops += 1;
                self.body(Body::Statement(node.statement), function, Vec::new(), false);
                self.loops -= 1;
                self.condition(range(node), "do-while", node.condition, [None; 2], function);
            }
            Statement::For(node) => self.for_loop(node, function),
            Statement::Foreach(node) => self.foreach_loop(node, function),
            Statement::Switch(node) => self.switch(node, function),
            Statement::Try(node) => self.attempt(node, function),
            Statement::Return(node) => self.return_value(node, function),
            Statement::Break(node) => self.jump(statement, level(node.level), function),
            Statement::Continue(node) => self.jump(statement, level(node.level), function),
            Statement::Goto(node) => {
                let outside = self
                    .attempts
                    .iter()
                    .filter(|attempt| !attempt.labels.iter().any(|name| name == node.label.value))
                    .count();
                self.jump_out_of(statement, outside, function);
            }
            Statement::Expression(node) => self.values(
                vec![Task {
                    discarded: true,
                    ..Task::of(node.expression)
                }],
                function,
            ),
            Statement::Echo(node) => {
                self.values(
                    node.values.iter().map(|value| Task::of(value)).collect(),
                    function,
                );
            }
            Statement::EchoTag(node) => {
                self.values(
                    node.values.iter().map(|value| Task::of(value)).collect(),
                    function,
                );
            }
            Statement::Unset(node) => {
                self.values(
                    node.values.iter().map(|value| Task::of(value)).collect(),
                    function,
                );
            }
            // Tags, labels, imports, `global` and a `;` alone hold nothing.
            _ => {}
        }
    }

    /// The number written as `statements` begin: their first one's own, or,
    /// where that is none or could be reached some other way, one that is
    /// added to `opening`, what is put in front of them.
    fn entry(
        &mut self,
        statements: &[Statement],
        function: usize,
        opening: &mut Vec<Piece>,
    ) -> u64 {
        match first_of(statements) {
            Some(first) if executable(first) => self.number_of(first),
            _ => {
                let number = self.number();
                let hit = self.hit(function, number);
                opening.extend([hit, text(";")]);
                number
            }
        }
    }

    /// Reads what a loop or an `if` runs, with `opening` in front of it and
    /// braces around it if it has none. Returns the number written as it is
    /// entered, where one is `asked` for.
    fn body(
        &mut self,
        body: Body,
        function: usize,
        mut opening: Vec<Piece>,
        asked: bool,
    ) -> Option<u64> {
        let statements = body.statements();
        let entered = asked.then(|| self.entry(statements, function, &mut opening));
        match body {
            Body::Statement(Statement::Block(block)) => {
                self.insert(range(&block.left_brace).1, Side::Here, opening);
            }
            Body::Colon(colon, _) => self.insert(range(&colon).1, Side::Here, opening),
            // `while (next()) ?>`: there is nothing to go around.
            Body::Statement(Statement::ClosingTag(tag)) => {
                opening.insert(0, text("{"));
                opening.push(text("}"));
                self.insert(self.before_tag(tag), Side::Ending, opening);
            }
            Body::Statement(statement) => {
                let around = self.extent(statement);
                opening.insert(0, text("{"));
                self.enclose(around, opening, vec![text("}")]);
            }
        }
        self.read(statements, function);
        entered
    }

    fn conditional(&mut self, node: &If, function: usize, next: Option<&Statement>) {
        /// An `if` or an `elseif`.
        struct Part<'b, 'arena> {
            at: (usize, usize),
            condition: &'b Expression<'arena>,
            body: Body<'b, 'arena>,
        }
        let mut parts = Vec::new();
        let otherwise = match &node.body {
            IfBody::Statement(body) => {
                parts.push(Part {
                    at: range(node),
                    condition: node.condition,
                    body: Body::Statement(body.statement),
                });
                parts.extend(body.else_if_clauses.iter().map(|clause| Part {
                    at: range(clause),
                    condition: clause.condition,
                    body: Body::Statement(clause.statement),
                }));
                body.else_clause
                    .as_ref()
                    .map(|clause| Body::Statement(clause.statement))
            }
            IfBody::ColonDelimited(body) => {
                parts.push(Part {
                    at: range(node),
                    condition: node.condition,
                    body: Body::Colon(body.colon, body.statements.as_slice()),
                });
                parts.extend(body.else_if_clauses.iter().map(|clause| Part {
                    at: range(clause),
                    condition: clause.condition,
                    body: Body::Colon(clause.colon, clause.statements.as_slice()),
                }));
                body.else_clause
                    .as_ref()
                    .map(|clause| Body::Colon(clause.colon, clause.statements.as_slice()))
            }
        };
        // When every body leaves, what follows runs only if no condition held.
        let falls_out = parts.iter().any(|part| !leaves(part.body.statements()));
        let last = parts.len() - 1;
        for (place, part) in parts.iter().enumerate() {
            // A decision's own numbers say how it ended.
            let lone = self.branches_measured
                && !is_decision(part.condition)
                && !is_constant(part.condition);
            let held = self.body(part.body, function, Vec::new(), lone);
            let failed = if !lone {
                None
            } else if place < last {
                let number = self.number();
                let hit = self.hit(function, number);
                self.wrap(
                    range(parts[place + 1].condition),
                    vec![text("(("), hit, text(")&&(")],
                    vec![text("))")],
                );
                Some(number)
            } else if otherwise.is_some() {
                // Read below, and its number with it.
                None
            } else if let Some(next) = next.filter(|_| !falls_out) {
                Some(self.number_of(next))
            } else {
                let number = self.number();
                let hit = self.hit(function, number);
                match &node.body {
                    IfBody::Statement(_) => {
                        // Its last body is there, braces and all, and so is
                        // the `;` that body's own statement may need.
                        let whole = (range(node).0, self.end_of_if(node));
                        self.enclose(whole, Vec::new(), vec![text("else{"), hit, text(";}")]);
                    }
                    IfBody::ColonDelimited(body) => self.insert(
                        range(&body.endif).0,
                        Side::Here,
                        vec![text("else:"), hit, text(";")],
                    ),
                }
                Some(number)
            };
            let failed = if place == last
                && let Some(otherwise) = otherwise
            {
                self.body(otherwise, function, Vec::new(), lone)
            } else {
                failed
            };
            let kind = if place == 0 { "if" } else { "elseif" };
            self.condition(part.at, kind, part.condition, [held, failed], function);
        }
    }

    fn end_of_if(&self, node: &If) -> usize {
        let IfBody::Statement(body) = &node.body else {
            unreachable!("an `if` with an `endif` ends there");
        };
        let last = body
            .else_if_clauses
            .last()
            .map_or(body.statement, |clause| clause.statement);
        self.end_of(last).0
    }

    fn while_loop(&mut self, node: &While, function: usize) {
        let body = match &node.body {
            WhileBody::Statement(body) => Body::Statement(body),
            WhileBody::ColonDelimited(body) => Body::Colon(body.colon, body.statements.as_slice()),
        };
        self.conditional_loop(range(node), "while", Some(node.condition), body, function);
    }

    fn for_loop(&mut self, node: &For, function: usize) {
        let body = match &node.body {
            ForBody::Statement(body) => Body::Statement(body),
            ForBody::ColonDelimited(body) => Body::Colon(body.colon, body.statements.as_slice()),
        };
        let (condition, others) = match node.conditions.nodes.split_last() {
            Some((last, others)) => (Some(*last), others),
            None => (None, [].as_slice()),
        };
        // Of several conditions the last one decides.
        let discarded = node
            .initializations
            .iter()
            .chain(others)
            .chain(node.increments.iter())
            .map(|part| Task {
                discarded: true,
                ..Task::of(part)
            })
            .collect();
        self.values(discarded, function);
        self.conditional_loop(range(node), "for", condition, body, function);
    }

    fn conditional_loop(
        &mut self,
        at: (usize, usize),
        kind: &str,
        condition: Option<&Expression>,
        body: Body,
        function: usize,
    ) {
        let lone = self.branches_measured
            && condition
                .is_some_and(|condition| !is_decision(condition) && !is_constant(condition));
        self.loops += 1;
        let entered = self.body(body, function, Vec::new(), lone);
        self.loops -= 1;
        if let Some(condition) = condition {
            self.condition(at, kind, condition, [entered, None], function);
        }
    }

    fn foreach_loop(&mut self, node: &Foreach, function: usize) {
        let body = match &node.body {
            ForeachBody::Statement(body) => Body::Statement(body),
            ForeachBody::ColonDelimited(body) => {
                Body::Colon(body.colon, body.statements.as_slice())
            }
        };
        self.values(vec![Task::of(node.expression)], function);
        self.values(
            node.target
                .key()
                .into_iter()
                .chain([node.target.value()])
                .map(Task::of)
                .collect(),
            function,
        );
        self.loops += 1;
        if self.branches_measured {
            // A local the body sets, read once the loop is over.
            let zero = self.number();
            let ran = vec![Piece::Local(zero), text("=1;")];
            let around = self.extent_of_loop(node);
            let hit = self.hit(function, zero);
            let mut after = vec![text("if(!"), Piece::Local(zero), text(")"), hit, text(";")];
            if self.functions[function].file {
                after.extend([text("unset("), Piece::Local(zero), text(");")]);
            }
            self.enclose(around, vec![Piece::Local(zero), text("=0;")], after);
            let entered = self
                .body(body, function, ran, true)
                .expect("a number was asked for");
            self.branch(
                range(node),
                "foreach",
                vec![
                    outcome("zero", "zero iterations", zero),
                    outcome("entered", "entered", entered),
                ],
            );
        } else {
            self.body(body, function, Vec::new(), false);
        }
        self.loops -= 1;
    }

    /// `extent` of a `foreach`, from the loop itself.
    fn extent_of_loop(&mut self, node: &Foreach) -> (usize, usize) {
        let (end, unended) = match &node.body {
            ForeachBody::Statement(body) => self.end_of(body),
            ForeachBody::ColonDelimited(body) => self.after(&body.terminator),
        };
        if unended && self.ended.insert(end) {
            self.insert(end, Side::Ending, vec![text(";")]);
        }
        (range(node).0, end)
    }

    fn switch(&mut self, node: &Switch, function: usize) {
        self.values(vec![Task::of(node.expression)], function);
        self.loops += 1;
        let cases = node.body.cases();
        let mut outcomes = Vec::new();
        // The local that says the case before ran into this one, named after
        // the first number that is written only where it did not.
        let mut fell = None::<u64>;
        let mut falling = false;
        for (place, case) in cases.iter().enumerate() {
            if let Some(expression) = case.expression() {
                self.values(vec![Task::of(expression)], function);
            }
            let statements = case.statements();
            if self.branches_measured {
                let mut opening = Vec::new();
                let number = if falling {
                    // Reached by its own expression only where the case
                    // before did not run into it.
                    let flag = fell.expect("a case that runs on sets it");
                    let number = self.number();
                    let hit = self.hit(function, number);
                    opening.extend([
                        text("if(!"),
                        Piece::Local(flag),
                        text(")"),
                        hit,
                        text(";"),
                        Piece::Local(flag),
                        text("=0;"),
                    ]);
                    number
                } else {
                    self.entry(statements, function, &mut opening)
                };
                let separator = range(case.separator()).1;
                self.insert(separator, Side::Here, opening);
                falling = place + 1 < cases.len() && !leaves(statements);
                if falling {
                    let flag = *fell.get_or_insert(number);
                    let set = vec![Piece::Local(flag), text("=1;")];
                    // Before the next case, where it is code again whatever
                    // the statements here end in.
                    self.insert(range(&cases[place + 1]).0, Side::Here, set);
                }
                let label = match case {
                    SwitchCase::Expression(_) => self.text((range(case).0, separator)),
                    SwitchCase::Default(_) => "default".to_owned(),
                };
                outcomes.push(Outcome {
                    suffix: place.to_string().into(),
                    label: label.into(),
                    number,
                });
            }
            self.read(statements, function);
        }
        self.loops -= 1;
        if !self.branches_measured {
            return;
        }
        if let Some(flag) = fell {
            let (end, _) = match &node.body {
                SwitchBody::BraceDelimited(_) => (range(node).1, false),
                SwitchBody::ColonDelimited(body) => self.after(&body.terminator),
            };
            self.enclose(
                (range(node).0, end),
                vec![Piece::Local(flag), text("=0;")],
                Vec::new(),
            );
        }
        if !node.body.has_default_case() {
            // Which is where a value no case matches goes already.
            let number = self.number();
            let hit = self.hit(function, number);
            let mut otherwise = Vec::new();
            if cases.last().is_some_and(|last| !leaves(last.statements())) {
                otherwise.push(text("break;"));
            }
            otherwise.extend([text("default:"), hit, text(";")]);
            let end = match &node.body {
                SwitchBody::BraceDelimited(body) => range(&body.right_brace).0,
                SwitchBody::ColonDelimited(body) => range(&body.end_switch).0,
            };
            self.insert(end, Side::Here, otherwise);
            outcomes.push(outcome("none", "no case matched", number));
        }
        self.branch(range(node), "switch", outcomes);
    }

    // Leaving a `try` without an exception.

    fn attempt(&mut self, node: &Try, function: usize) {
        let measured = self.branches_measured && !node.catch_clauses.is_empty();
        if measured && self.functions[function].by_reference {
            self.limitation(
                range(node),
                "try-in-reference-function",
                "what this function returns has to stay a variable, so whether the try completes is not observed; its statements are",
            );
        }
        let measured = measured && !self.functions[function].by_reference;
        let mut outcomes = Vec::new();
        if measured {
            let number = self.number();
            self.attempts.push(Attempt {
                number,
                loops: self.loops,
                left: false,
                labels: labels(&node.block),
            });
            self.read(node.block.statements.as_slice(), function);
            let attempt = self.attempts.pop().expect("pushed above");
            let falls_out = !leaves(node.block.statements.as_slice());
            if falls_out {
                let hit = self.hit(function, number);
                self.insert(
                    range(&node.block.right_brace).0,
                    Side::Here,
                    vec![hit, text(";")],
                );
            }
            // One that ends in a `throw` completes no way at all.
            if falls_out || attempt.left {
                outcomes.push(outcome("completed", "completed without catch", number));
            }
        } else {
            self.read(node.block.statements.as_slice(), function);
        }
        for (place, clause) in node.catch_clauses.iter().enumerate() {
            if measured {
                let mut opening = Vec::new();
                let number = self.entry(clause.block.statements.as_slice(), function, &mut opening);
                self.insert(range(&clause.block.left_brace).1, Side::Here, opening);
                let head = (range(clause).0, range(&clause.right_parenthesis).1);
                outcomes.push(Outcome {
                    suffix: format!("catch{place}").into(),
                    label: self.text(head).into(),
                    number,
                });
            }
            self.read(clause.block.statements.as_slice(), function);
        }
        if let Some(clause) = &node.finally_clause {
            self.read(clause.block.statements.as_slice(), function);
        }
        if measured {
            self.branch(range(node), "try", outcomes);
        }
    }

    /// A `break` or `continue` out of `level` loops.
    fn jump(&mut self, statement: &Statement, level: usize, function: usize) {
        let left = self
            .attempts
            .iter()
            .rev()
            .take_while(|attempt| self.loops - attempt.loops < level)
            .count();
        self.jump_out_of(statement, left, function);
    }

    /// Writes the numbers of the `count` innermost `try`s that `statement`
    /// leaves.
    fn jump_out_of(&mut self, statement: &Statement, count: usize, function: usize) {
        let from = self.attempts.len() - count;
        let numbers = self.attempts[from..]
            .iter_mut()
            .map(|attempt| {
                attempt.left = true;
                attempt.number
            })
            .collect::<Vec<_>>();
        let around = (range(statement).0, self.end_of(statement).0);
        for number in numbers {
            let hit = self.hit(function, number);
            self.enclose(around, vec![hit, text(";")], Vec::new());
        }
    }

    /// A `return` inside `try`s completes them, once its value is worked out.
    fn return_value(&mut self, node: &Return, function: usize) {
        let Some(value) = node.value else {
            for place in 0..self.attempts.len() {
                self.attempts[place].left = true;
                let hit = self.hit(function, self.attempts[place].number);
                self.enclose(
                    (range(node).0, self.after(&node.terminator).0),
                    vec![hit, text(";")],
                    Vec::new(),
                );
            }
            return;
        };
        for place in 0..self.attempts.len() {
            self.attempts[place].left = true;
            let number = self.attempts[place].number;
            self.wrap(
                range(value),
                vec![text(" \\PHPUnit_Supercov::r(")],
                vec![text(","), Piece::Number(number), text(")")],
            );
        }
        self.values(vec![Task::of(value)], function);
    }

    // Functions.

    fn parameters(&mut self, list: &FunctionLikeParameterList) {
        for parameter in &list.parameters {
            self.constants(parameter.attribute_lists.iter().map(Node::AttributeList));
            if let Some(default) = &parameter.default_value {
                self.constants([Node::Expression(default.value)]);
            }
            if let Some(hooks) = &parameter.hooks {
                self.hooks(parameter.variable.name, hooks);
            }
        }
    }

    fn enter(&mut self, function: Function) -> (usize, Vec<Attempt>, usize) {
        self.functions.push(function);
        (
            self.functions.len() - 1,
            std::mem::take(&mut self.attempts),
            std::mem::take(&mut self.loops),
        )
    }

    fn function(
        &mut self,
        at: (usize, usize),
        name: Option<String>,
        block: &Block,
        by_reference: bool,
    ) {
        let (function, attempts, loops) = self.enter(Function {
            by_reference,
            file: false,
            writes: 0,
        });
        let mut opening = vec![Piece::Reference(function)];
        let number = self.entry(block.statements.as_slice(), function, &mut opening);
        self.insert(range(&block.left_brace).1, Side::Here, opening);
        self.point(at, PointKind::Function, name, number);
        self.read(block.statements.as_slice(), function);
        self.attempts = attempts;
        self.loops = loops;
    }

    /// An arrow function, or a property hook written like one: its body is a
    /// value, and entering it is evaluating that.
    fn arrow(
        &mut self,
        at: (usize, usize),
        name: Option<String>,
        body: &Expression,
        by_reference: bool,
    ) {
        let (function, attempts, loops) = self.enter(Function {
            by_reference,
            file: false,
            writes: 0,
        });
        // It writes through the class: there is no statement to take the
        // reference in.
        if by_reference {
            self.limitation(
                at,
                "by-reference-arrow-function",
                "what this function returns has to stay a variable, so there is no place to observe that it ran",
            );
        } else {
            let number = self.number();
            self.before_value(body, function, number);
            self.point(at, PointKind::Function, name, number);
            self.point(range(body), PointKind::Statement, None, number);
        }
        self.values(vec![Task::of(body)], function);
        self.attempts = attempts;
        self.loops = loops;
        self.functions[function].writes = 0;
    }

    fn closure(&mut self, node: &Closure) {
        self.constants(node.attribute_lists.iter().map(Node::AttributeList));
        self.parameters(&node.parameter_list);
        self.function(range(node), None, &node.body, node.ampersand.is_some());
    }

    fn arrow_function(&mut self, node: &ArrowFunction) {
        self.constants(node.attribute_lists.iter().map(Node::AttributeList));
        self.parameters(&node.parameter_list);
        self.arrow(range(node), None, node.expression, node.ampersand.is_some());
    }

    fn hooks(&mut self, property: &[u8], list: &PropertyHookList) {
        for hook in &list.hooks {
            self.constants(hook.attribute_lists.iter().map(Node::AttributeList));
            if let Some(parameters) = &hook.parameter_list {
                self.parameters(parameters);
            }
            let name = Some(format!(
                "{}::{}",
                String::from_utf8_lossy(property),
                String::from_utf8_lossy(hook.name.value)
            ));
            let by_reference = hook.ampersand.is_some();
            match &hook.body {
                PropertyHookBody::Abstract(_) => {}
                PropertyHookBody::Concrete(PropertyHookConcreteBody::Block(block)) => {
                    self.function(range(hook), name, block, by_reference);
                }
                PropertyHookBody::Concrete(PropertyHookConcreteBody::Expression(body)) => {
                    self.arrow(range(hook), name, body.expression, by_reference);
                }
            }
        }
    }

    fn members(&mut self, members: &[ClassLikeMember]) {
        for member in members {
            match member {
                ClassLikeMember::Method(node) => {
                    self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                    self.parameters(&node.parameter_list);
                    if let MethodBody::Concrete(block) = &node.body {
                        let name = String::from_utf8_lossy(node.name.value).into_owned();
                        self.function(range(node), Some(name), block, node.ampersand.is_some());
                    }
                }
                ClassLikeMember::Property(Property::Hooked(node)) => {
                    self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                    self.constants([Node::PropertyItem(&node.item)]);
                    self.hooks(node.item.variable().name, &node.hook_list);
                }
                ClassLikeMember::Property(Property::Plain(_))
                | ClassLikeMember::TraitUse(_)
                | ClassLikeMember::Constant(_)
                | ClassLikeMember::EnumCase(_) => {
                    self.constants([Node::ClassLikeMember(member)]);
                }
            }
        }
    }

    /// Reads what PHP works out before any code runs, a default or an
    /// attribute's argument: nothing in it can be observed but the closures
    /// PHP 8.5 allows there, which run like any other.
    fn constants<'b, 'arena: 'b>(&mut self, nodes: impl IntoIterator<Item = Node<'b, 'arena>>) {
        let mut nodes = nodes.into_iter().collect::<Vec<_>>();
        while let Some(node) = nodes.pop() {
            match node {
                Node::Closure(closure) => self.closure(closure),
                Node::ArrowFunction(arrow) => self.arrow_function(arrow),
                other => other.visit_children(|child| nodes.push(child)),
            }
        }
    }

    // Values.

    /// Reads expressions, one after another and without recursion: a string
    /// put together from ten thousand parts is a tree as deep.
    fn values(&mut self, mut tasks: Vec<Task>, function: usize) {
        tasks.reverse();
        while let Some(task) = tasks.pop() {
            let from = tasks.len();
            match task.node {
                Node::Expression(expression) => {
                    self.value(expression, task, function, &mut tasks);
                }
                other => other.visit_children(|child| {
                    tasks.push(Task {
                        node: child,
                        quiet: false,
                        discarded: false,
                    });
                }),
            }
            // The first is read first.
            tasks[from..].reverse();
        }
    }

    fn value<'b, 'arena>(
        &mut self,
        expression: &'b Expression<'arena>,
        task: Task<'b, 'arena>,
        function: usize,
        tasks: &mut Vec<Task<'b, 'arena>>,
    ) {
        match expression {
            Expression::Parenthesized(node) => tasks.push(Task {
                node: Node::Expression(node.expression),
                ..task
            }),
            Expression::Binary(node) if connective(node).is_some() => {
                // `$x or die()` and `$ready && $this->run();` decide whether
                // to do something; what it comes to is nobody's question.
                if task.discarded || never_returns(node.rhs) {
                    self.decide(range(node), "guard", node.lhs, [None; 2], function, tasks);
                    tasks.push(Task {
                        discarded: task.discarded,
                        ..Task::of(node.rhs)
                    });
                } else {
                    let at = range(node);
                    self.decide(at, "value", expression, [None; 2], function, tasks);
                }
            }
            Expression::UnaryPrefix(_) if is_decision(expression) => {
                let at = range(expression);
                self.decide(at, "value", expression, [None; 2], function, tasks);
            }
            Expression::Binary(node)
                if matches!(node.operator, BinaryOperator::NullCoalesce(_)) =>
            {
                if self.branches_measured {
                    let (left, right) = (self.number(), self.number());
                    self.wrap(
                        range(node.lhs),
                        vec![text(" \\PHPUnit_Supercov::c(")],
                        vec![text(" ?? null,"), Piece::Number(left), text(")")],
                    );
                    self.before_value(node.rhs, function, right);
                    self.fallback(range(node), left, right);
                }
                tasks.push(Task::quiet(node.lhs));
                tasks.push(Task::of(node.rhs));
            }
            Expression::Assignment(node)
                if matches!(node.operator, AssignmentOperator::Coalesce(_)) =>
            {
                if self.branches_measured {
                    self.assigned_unless_set(range(node), node.rhs, function);
                }
                tasks.push(Task::quiet(node.lhs));
                tasks.push(Task::of(node.rhs));
            }
            Expression::Conditional(node) => self.ternary(node, function, tasks),
            Expression::Match(node) => self.matching(node, function, tasks),
            Expression::Closure(node) => self.closure(node),
            Expression::ArrowFunction(node) => self.arrow_function(node),
            Expression::AnonymousClass(node) => {
                self.constants(node.attribute_lists.iter().map(Node::AttributeList));
                if let Some(arguments) = &node.argument_list {
                    tasks.push(Task {
                        node: Node::ArgumentList(arguments),
                        ..Task::of(expression)
                    });
                }
                self.members(node.members.as_slice());
            }
            Expression::Construct(Construct::Isset(node)) => {
                tasks.extend(node.values.iter().map(|value| Task::quiet(value)));
            }
            Expression::Construct(Construct::Empty(node)) => tasks.push(Task::quiet(node.value)),
            Expression::CompositeString(node) => {
                let parts = match node {
                    CompositeString::ShellExecute(string) => &string.parts,
                    CompositeString::Interpolated(string) => &string.parts,
                    CompositeString::Document(string) => &string.parts,
                };
                for part in parts {
                    let inside = match part {
                        StringPart::Literal(_) => continue,
                        StringPart::Expression(inside) => inside,
                        StringPart::BracedExpression(braced) => braced.expression,
                    };
                    self.chain(inside, false, true, tasks);
                }
            }
            Expression::Access(_)
            | Expression::Call(_)
            | Expression::ArrayAccess(_)
            | Expression::ArrayAppend(_) => {
                self.chain(expression, task.quiet, false, tasks);
            }
            other => Node::Expression(other).visit_children(|child| {
                child.visit_children(|child| {
                    tasks.push(Task {
                        node: child,
                        ..Task::of(expression)
                    });
                });
            }),
        }
    }

    /// The two outcomes of an operator with a value to fall back on.
    fn fallback(&mut self, at: (usize, usize), left: u64, right: u64) {
        self.branch(
            at,
            "logical-value",
            vec![
                outcome("left", "left value used", left),
                outcome("right", "right value used", right),
            ],
        );
    }

    /// `$a ??= b()`: `b()` clears the local that says it was not needed.
    fn assigned_unless_set(&mut self, at: (usize, usize), value: &Expression, function: usize) {
        let (skipped, assigned) = (self.number(), self.number());
        self.wrap(
            at,
            vec![
                text("(("),
                Piece::Local(skipped),
                text("=1)?\\PHPUnit_Supercov::k("),
            ],
            vec![
                text(","),
                Piece::Local(skipped),
                text(","),
                Piece::Number(skipped),
                text("):0)"),
            ],
        );
        let hit = self.hit(function, assigned);
        self.wrap(
            range(value),
            vec![
                text("(("),
                Piece::Local(skipped),
                text("=0)===0&&("),
                hit,
                text(")?("),
            ],
            vec![text("):0)")],
        );
        self.branch(
            at,
            "logical-assignment",
            vec![
                outcome("skipped", "assignment skipped", skipped),
                outcome("assigned", "right value assigned", assigned),
            ],
        );
    }

    fn ternary<'b, 'arena>(
        &mut self,
        node: &'b Conditional<'arena>,
        function: usize,
        tasks: &mut Vec<Task<'b, 'arena>>,
    ) {
        if let Some(then) = node.then {
            let at = range(node);
            self.decide(at, "ternary", node.condition, [None; 2], function, tasks);
            tasks.push(Task::of(then));
        } else {
            if self.branches_measured {
                let (left, right) = (self.number(), self.number());
                self.wrap(
                    range(node.condition),
                    vec![text(" \\PHPUnit_Supercov::t(")],
                    vec![text(","), Piece::Number(left), text(")")],
                );
                self.before_value(node.r#else, function, right);
                self.fallback(range(node), left, right);
            }
            tasks.push(Task::of(node.condition));
        }
        tasks.push(Task::of(node.r#else));
    }

    fn matching<'b, 'arena>(
        &mut self,
        node: &'b Match<'arena>,
        function: usize,
        tasks: &mut Vec<Task<'b, 'arena>>,
    ) {
        tasks.push(Task::of(node.expression));
        let mut outcomes = Vec::new();
        for (place, arm) in node.arms.iter().enumerate() {
            let label = match arm {
                MatchArm::Expression(arm) => {
                    tasks.extend(arm.conditions.iter().map(|condition| Task::of(condition)));
                    let conditions = (
                        range(arm.conditions.nodes[0]).0,
                        range(arm.conditions.nodes[arm.conditions.nodes.len() - 1]).1,
                    );
                    self.text(conditions)
                }
                MatchArm::Default(_) => "default".to_owned(),
            };
            if self.branches_measured {
                let number = self.number();
                self.before_value(arm.expression(), function, number);
                outcomes.push(Outcome {
                    suffix: place.to_string().into(),
                    label: label.into(),
                    number,
                });
            }
            tasks.push(Task::of(arm.expression()));
        }
        if !outcomes.is_empty() {
            self.branch(range(node), "match", outcomes);
        }
    }

    /// Reads a chain of members, elements and calls, `$a?->b->c($d)[0]`, from
    /// its end to what it starts from. `in_string` says a string holds it,
    /// where it has to start with a variable.
    fn chain<'b, 'arena>(
        &mut self,
        expression: &'b Expression<'arena>,
        quiet: bool,
        in_string: bool,
        tasks: &mut Vec<Task<'b, 'arena>>,
    ) {
        let mut at = expression;
        // Each `?->`: what it asks about, and where its member ends.
        let mut questions = Vec::new();
        let mut inner = Vec::new();
        let start = loop {
            at = match at {
                Expression::Access(Access::Property(node)) => {
                    inner.push(Node::ClassLikeMemberSelector(&node.property));
                    node.object
                }
                Expression::Access(Access::NullSafeProperty(node)) => {
                    inner.push(Node::ClassLikeMemberSelector(&node.property));
                    questions.push((node.object, range(node)));
                    node.object
                }
                Expression::Access(Access::StaticProperty(node)) => {
                    inner.push(Node::Variable(&node.property));
                    node.class
                }
                Expression::Access(Access::ClassConstant(node)) => {
                    inner.push(Node::ClassLikeConstantSelector(&node.constant));
                    node.class
                }
                Expression::Call(Call::Method(node)) => {
                    inner.push(Node::ArgumentList(&node.argument_list));
                    inner.push(Node::ClassLikeMemberSelector(&node.method));
                    node.object
                }
                Expression::Call(Call::NullSafeMethod(node)) => {
                    inner.push(Node::ArgumentList(&node.argument_list));
                    inner.push(Node::ClassLikeMemberSelector(&node.method));
                    questions.push((node.object, range(node)));
                    node.object
                }
                Expression::Call(Call::StaticMethod(node)) => {
                    inner.push(Node::ArgumentList(&node.argument_list));
                    inner.push(Node::ClassLikeMemberSelector(&node.method));
                    node.class
                }
                Expression::Call(Call::Function(node)) => {
                    if calls(node.function, b"get_defined_vars") {
                        // Without the locals of ours among them.
                        self.wrap(
                            range(node),
                            vec![text(" \\PHPUnit_Supercov::v(")],
                            vec![text(")")],
                        );
                    }
                    // PHP says what an `assert` that failed was by writing
                    // its code out again.
                    if !calls(node.function, b"assert") {
                        inner.push(Node::ArgumentList(&node.argument_list));
                    }
                    node.function
                }
                Expression::ArrayAccess(node) => {
                    inner.push(Node::Expression(node.index));
                    node.array
                }
                Expression::ArrayAppend(node) => node.array,
                start => break start,
            };
        };
        if self.branches_measured {
            self.null_safe(&questions, quiet, in_string);
        }
        tasks.push(Task {
            quiet,
            ..Task::of(start)
        });
        tasks.extend(inner.into_iter().rev().map(|node| Task {
            node,
            ..Task::of(expression)
        }));
    }

    /// The `?->`s of one chain, the last first. One that finds null skips the
    /// rest of the chain and every `?->` in it, which are then not asked: a
    /// local says so where there are several.
    fn null_safe(
        &mut self,
        questions: &[(&Expression, (usize, usize))],
        quiet: bool,
        in_string: bool,
    ) {
        if in_string {
            for (_, at) in questions {
                self.limitation(
                    *at,
                    "null-safe-in-string",
                    "a string can hold no call here, so whether the value was null is not observed",
                );
            }
            return;
        }
        let mut skipped = None;
        for (place, (object, at)) in questions.iter().enumerate().rev() {
            let (null, value) = (self.number(), self.number());
            let first = place + 1 == questions.len();
            let several = questions.len() > 1;
            let name = *skipped.get_or_insert(null);
            let mut end = Vec::new();
            if quiet {
                end.push(text(" ?? null"));
            }
            end.extend([
                text(","),
                Piece::Number(value),
                text(","),
                Piece::Number(null),
            ]);
            if several {
                end.extend([text(","), Piece::Local(name)]);
            }
            end.push(text(")"));
            let begin = match (several, first) {
                (false, _) => " \\PHPUnit_Supercov::n(",
                (true, true) => " \\PHPUnit_Supercov::f(",
                (true, false) => " \\PHPUnit_Supercov::m(",
            };
            self.wrap(range(*object), vec![text(begin)], end);
            self.branch(
                *at,
                "optional-chain",
                vec![
                    outcome("null", "null, the rest skipped", null),
                    outcome("value", "not null", value),
                ],
            );
        }
    }

    // Decisions.

    /// `decide` for a statement, with its conditions read at once.
    fn condition(
        &mut self,
        at: (usize, usize),
        kind: &str,
        condition: &Expression,
        known: [Option<u64>; 2],
        function: usize,
    ) {
        let mut tasks = Vec::new();
        self.decide(at, kind, condition, known, function, &mut tasks);
        self.values(tasks, function);
    }

    /// A branch on a condition: `at` is what branches, and `known` are the
    /// numbers something else writes exactly where the condition held, and
    /// where it did not.
    fn decide<'b, 'arena>(
        &mut self,
        at: (usize, usize),
        kind: &str,
        condition: &'b Expression<'arena>,
        known: [Option<u64>; 2],
        function: usize,
        tasks: &mut Vec<Task<'b, 'arena>>,
    ) {
        let conditions = conditions_of(condition);
        tasks.extend(
            conditions
                .iter()
                .map(|condition| Task::of(condition.expression)),
        );
        if !self.branches_measured || (conditions.len() == 1 && is_constant(condition)) {
            return;
        }
        if conditions.len() > WIDEST {
            self.limitation(
                range(condition),
                "decision-too-wide",
                "more than 24 conditions, so only what the decision came to is observed, not whether each condition decided it",
            );
        }
        if conditions.len() == 1 || conditions.len() > WIDEST {
            let numbers = known.map(|known| known.unwrap_or_else(|| self.number()));
            let hits = [0, 1].map(|side| {
                known[side]
                    .is_none()
                    .then(|| self.hit(function, numbers[side]))
            });
            self.observe(condition, hits);
            self.branch(
                at,
                kind,
                vec![
                    outcome("true", "true", numbers[0]),
                    outcome("false", "false", numbers[1]),
                ],
            );
            return;
        }
        let (decision, arms) = self.decision(at, kind, condition, &conditions);
        match decision_ends(&conditions) {
            Some(ends) => {
                for (condition, ends) in conditions.iter().zip(ends) {
                    let hits = ends.map(|end| {
                        end.map(|vector| {
                            let number = self.number();
                            let arm = usize::from(vector >> OUTCOME_SHIFT == 0);
                            let target = GoProbeTarget::End {
                                decision,
                                vector,
                                alternative: arms[arm] as u32,
                            };
                            self.proves(number, target, range(condition.expression).0);
                            self.hit(function, number)
                        })
                    });
                    self.observe(condition.expression, hits);
                }
            }
            None => self.add_up(&conditions, decision, arms),
        }
    }

    /// Declares a decision of several conditions, and the branch its outcomes
    /// are. Returns its place and the probes of the outcomes.
    fn decision(
        &mut self,
        at: (usize, usize),
        kind: &str,
        condition: &Expression,
        conditions: &[Condition],
    ) -> (u32, [u64; 2]) {
        let place = range(condition);
        let id = self.id("decision", place);
        let branch = format!("{id}:outcome");
        let arms = [true, false].map(|outcome| {
            self.probe(
                GoProbeTarget::Alternative {
                    branch: branch.clone(),
                    alternative: format!("{branch}:{outcome}"),
                },
                at.0,
            )
        });
        let (line, column) = self.position(at.0);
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
            source: self.text(at),
        });
        let (line, column) = self.position(place.0);
        let written = conditions
            .iter()
            .map(|condition| {
                let (start, end) = range(condition.expression);
                String::from_utf8_lossy(&self.source[start..end]).into_owned()
            })
            .collect();
        self.decisions.push(DecisionMeta {
            id,
            file: self.file.to_owned(),
            line,
            column,
            source: self.text(place),
            conditions: written,
            kind: kind.to_owned(),
        });
        (self.decisions.len() as u32 - 1, arms)
    }

    /// Writes one number where `condition` is true and another where it is
    /// false, and leaves it as true or false as it was.
    fn observe(&mut self, condition: &Expression, hits: [Option<Piece>; 2]) {
        let end = match hits {
            [Some(yes), Some(no)] => vec![text(")?("), yes, text("):!("), no, text("))")],
            [Some(yes), None] => vec![text(")&&("), yes, text("))")],
            [None, Some(no)] => vec![text(")||!("), no, text("))")],
            [None, None] => return,
        };
        self.wrap(range(condition), vec![text("((")], end);
    }

    /// The conditions of a decision where one is reached by several paths:
    /// each adds its digit to a local, and the one that ends it writes the
    /// sum.
    fn add_up(&mut self, conditions: &[Condition], decision: u32, arms: [u64; 2]) {
        let range_of = PhpRange {
            start: self.taken_by_ranges,
            conditions: conditions.len() as u8,
            decision,
            arms,
        };
        self.taken_by_ranges = range_of.end();
        let digits = 3_u64.pow(conditions.len() as u32);
        let local = self.number();
        for (place, condition) in conditions.iter().enumerate() {
            let weight = 3_u64.pow(place as u32);
            let [yes, no] =
                [(1, condition.next[0]), (2, condition.next[1])].map(|(digit, next)| {
                    let value = digit * weight;
                    match next {
                        Next::Condition(_) => vec![
                            Piece::Local(local),
                            text(if place == 0 { "=" } else { "+=" }),
                            Piece::Text(value.to_string().into()),
                        ],
                        Next::Outcome(outcome) => vec![Piece::Sum {
                            number: range_of.start + u64::from(outcome) * digits + value,
                            local: (place > 0).then_some(local),
                        }],
                    }
                });
            let mut end = vec![text(")?(")];
            end.extend(yes);
            end.push(text("):!("));
            end.extend(no);
            end.push(text("))"));
            self.wrap(range(condition.expression), vec![text("((")], end);
        }
        self.ranges.push(range_of);
    }

    /// Where the runtime is loaded in a file of these statements.
    fn header(&self, statements: &[Statement]) -> Option<Header> {
        let mut found = None;
        let after = |terminator: &Terminator| {
            let (at, unended) = self.after(terminator);
            let before = if unended {
                HeaderBefore::ClosingTag
            } else {
                HeaderBefore::Code
            };
            Some(Header { at, before })
        };
        for statement in statements {
            match statement {
                Statement::Inline(_) | Statement::Noop(_) | Statement::ClosingTag(_) => {}
                Statement::OpeningTag(tag) => {
                    found = found.or(Some(Header {
                        at: range(tag).1,
                        before: HeaderBefore::OpeningTag,
                    }));
                }
                Statement::EchoTag(tag) => {
                    return found.or(Some(Header {
                        at: range(tag).0,
                        before: HeaderBefore::Text,
                    }));
                }
                Statement::Declare(node) => match &node.body {
                    DeclareBody::Statement(Statement::Noop(end)) => {
                        found = Some(Header {
                            at: range(end).1,
                            before: HeaderBefore::Code,
                        });
                    }
                    DeclareBody::Statement(Statement::ClosingTag(tag)) => {
                        found = Some(Header {
                            at: self.before_tag(tag),
                            before: HeaderBefore::ClosingTag,
                        });
                    }
                    _ => return found,
                },
                Statement::Namespace(node) => {
                    return match &node.body {
                        NamespaceBody::Implicit(body) => after(&body.terminator),
                        NamespaceBody::BraceDelimited(body) => Some(Header {
                            at: range(&body.left_brace).1,
                            before: HeaderBefore::Code,
                        }),
                    };
                }
                _ => return found,
            }
        }
        found
    }
}

/// How many loops a `break` or `continue` leaves.
fn level(level: Option<&Expression>) -> usize {
    match level.map(unparenthesized) {
        Some(Expression::Literal(Literal::Integer(integer))) => {
            integer.value.unwrap_or(1).max(1) as usize
        }
        _ => 1,
    }
}

/// Where text outside PHP opens it with `<?` alone, if it does. A processing
/// instruction of XML starts so too, with its name right after.
fn short_tag(text: &[u8]) -> Option<usize> {
    const WORDS: &[&[u8]] = &[
        b"if", b"else", b"end", b"for", b"while", b"switch", b"echo", b"include", b"require",
        b"return", b"print",
    ];
    memchr::memmem::find_iter(text, b"<?").find(|at| {
        let after = &text[at + 2..];
        match after.first() {
            None => false,
            Some(byte) if byte.is_ascii_whitespace() => true,
            Some(b'$' | b'}' | b'/' | b'#' | b'@') => true,
            Some(_) => WORDS.iter().any(|word| {
                after
                    .get(..word.len())
                    .is_some_and(|written| written.eq_ignore_ascii_case(word))
            }),
        }
    })
}

/// Reads a file's obligations. `file` is the path the report names it by.
pub fn build_php_obligations(file: &str, source: &[u8]) -> Result<PhpFileObligations, PhpRefusal> {
    build_php_obligations_for(file, source, crate::metric_selection::selected().branches)
}

fn build_php_obligations_for(
    file: &str,
    source: &[u8],
    branches_measured: bool,
) -> Result<PhpFileObligations, PhpRefusal> {
    let arena = bumpalo::Bump::new();
    let program = parse(&arena, file, source);
    let mut collector = Collector::new(file, source, branches_measured);
    if let Some(error) = program.errors.first() {
        let at = range(error);
        let (line, column) = collector.position(at.0.min(source.len()));
        let start = collector.lines[line - 1];
        let mut written = collector.text((start, source.len()));
        if written.chars().count() > 120 {
            written = written.chars().take(117).collect::<String>() + "...";
        }
        return Err(PhpRefusal::Syntax(format!(
            "{error} at line {line}, column {column}: {written}"
        )));
    }
    collector.comments = program
        .trivia
        .iter()
        .filter(|trivia| {
            matches!(
                trivia.kind,
                TriviaKind::SingleLineComment | TriviaKind::HashComment
            )
        })
        .map(|trivia| range(trivia).0)
        .collect();
    collector.functions.push(Function {
        by_reference: false,
        file: true,
        writes: 0,
    });
    collector.read(program.statements.as_slice(), 0);
    if let Some(at) = collector.short_tag {
        return Err(PhpRefusal::ShortTags {
            line: collector.position(at).0,
        });
    }
    let header = collector.header(program.statements.as_slice());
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
    // The file's own code writes through the class.
    let mut writes = collector
        .functions
        .iter()
        .map(|function| function.writes)
        .collect::<Vec<_>>();
    writes[0] = 0;
    Ok(PhpFileObligations {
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
        taken: collector.taken,
        ranges: collector.ranges,
        taken_by_ranges: collector.taken_by_ranges,
        edits,
        writes,
        header,
    })
}

impl PhpFileObligations {
    /// The file with its probes: `runtime` is the statement that loads what
    /// they write to, `numbers` how many numbers files before this one take,
    /// and `sums` where the numbers of its ranges start.
    pub fn render(&self, source: &[u8], runtime: &str, numbers: u64, sums: u64) -> Vec<u8> {
        let mut written = Vec::with_capacity(source.len() * 2 + runtime.len());
        let mut at = 0;
        let mut header = self.header.filter(|_| !self.edits.is_empty());
        for edit in &self.edits {
            if let Some(place) = header
                && (place.at, Side::Here) <= (edit.at, edit.side)
            {
                written.extend_from_slice(&source[at..place.at]);
                at = place.at;
                place.write(runtime, &mut written);
                header = None;
            }
            written.extend_from_slice(&source[at..edit.at]);
            at = edit.at;
            for piece in &edit.pieces {
                self.write(piece, numbers, sums, &mut written);
            }
        }
        written.extend_from_slice(&source[at..]);
        written
    }

    fn write(&self, piece: &Piece, numbers: u64, sums: u64, written: &mut Vec<u8>) {
        use std::io::Write;
        let array = |function: usize| {
            if self.writes[function] > 1 {
                "$__s"
            } else {
                "\\PHPUnit_Supercov::$h"
            }
        };
        let done = match piece {
            Piece::Text(text) => written.write_all(text.as_bytes()),
            Piece::Hit { function, number } => {
                write!(written, "{}[{}]=1", array(*function), numbers + number)
            }
            Piece::Sum {
                number,
                local: None,
            } => write!(written, "\\PHPUnit_Supercov::$w[{}]=1", sums + number),
            Piece::Sum {
                number,
                local: Some(local),
            } => write!(
                written,
                "\\PHPUnit_Supercov::$w[{}+$__s{}]=1",
                sums + number,
                numbers + local
            ),
            Piece::Number(number) => write!(written, "{}", numbers + number),
            Piece::Local(number) => write!(written, "$__s{}", numbers + number),
            Piece::Reference(function) if self.writes[*function] > 1 => {
                written.write_all(b"$__s=&\\PHPUnit_Supercov::$h;")
            }
            Piece::Reference(_) => Ok(()),
        };
        done.expect("a vector takes what is written to it");
    }
}

impl Header {
    fn write(self, runtime: &str, written: &mut Vec<u8>) {
        let (before, after) = match self.before {
            HeaderBefore::Code => ("", ""),
            HeaderBefore::OpeningTag => (" ", ""),
            HeaderBefore::ClosingTag => (";", ""),
            HeaderBefore::Text => ("<?php ", "?>"),
        };
        for part in [before, runtime, after] {
            written.extend_from_slice(part.as_bytes());
        }
    }
}
