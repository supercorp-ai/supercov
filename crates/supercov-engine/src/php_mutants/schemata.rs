//! Every mutant of a file in one copy of it, each behind a switch.
//!
//! A process has at most one mutant, whose number `PHPUnit_Supercov::$m`
//! holds, so the copy is loaded once and forked for each of them. A mutant is
//! the smallest expression or statement around what it changes, written again
//! with the change beside the one that is there:
//!
//! ```php
//! return ($__sm===7?($a - $b):($a + $b));
//! {if($__sm===8){;}else{$this->save();}}
//! ```
//!
//! Each such copy is written on one line, so the lines of the file are where
//! they were. A mutant that no switch can hold (who may call a method, a
//! parameter's default) has a file of its own that takes the place of the
//! original in the process that tests it.

use std::collections::{BTreeMap, HashSet};

use mago_database::file::FileId;
use mago_span::HasSpan;
use mago_syntax::ast::{
    Access, Call, Expression, ForBody, ForeachBody, ForeachTarget, Node, Program, PropertyHookBody,
    PropertyHookConcreteBody, Statement, UnaryPrefixOperator, WhileBody,
};
use mago_syntax::lexer::Lexer;
use mago_syntax::settings::LexerSettings;
use mago_syntax::token::{Token, TokenKind};
use mago_syntax_core::input::Input;

use super::tree::Text;
use super::{Classes, Mutant, described, mutants_of};
use crate::php_instrumenter::{calls, parse, range, unparenthesized};

/// The number of the mutant that is on, and the variable of a function that
/// holds it: what `get_defined_vars()` finds is without names like this one.
const ACTIVE: &str = "\\PHPUnit_Supercov::$m";
const LOCAL: &str = "$__sm";

/// What each turn of a loop does: it is one fewer of those the test has.
const TURN: &str = "--\\PHPUnit_Supercov::$n||\\PHPUnit_Supercov::hang();";

/// The most the mutants of one place may take together, in bytes. With many
/// in a long array each would hold all the others.
const LONGEST: usize = 100_000;

/// How many switches a line has before one question for them all is asked
/// first. A loop that runs millions of times would look at each every time.
const WORTH_ASKING: usize = 3;

/// What may stand where an expression does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Any expression.
    Free,
    /// Any but what is looked at for whether it is there: `isset`, `??`.
    Quiet,
    /// Any but what can be a reference: a variable, or what a call returned.
    Reference,
    /// None: it is written to. What is inside, like an index, is free.
    Kept,
    /// None, nor anywhere inside: PHP works it out before the code runs, or
    /// takes the words of it.
    Nothing,
}

/// A place whose code can be written twice.
struct Site {
    range: (usize, usize),
    statement: bool,
    /// Where the body of its function begins, if it has one with braces.
    body: Option<usize>,
    /// Whether it holds what a function can have only once.
    once: bool,
}

/// Code that goes into the file whatever the mutant.
struct Fixed {
    range: (usize, usize),
    open: &'static str,
    /// What goes at the end of the range, if anything does.
    close: Option<&'static str>,
}

struct Function {
    body: Option<usize>,
    by_reference: bool,
    /// How many sites were open around it.
    sites: usize,
    /// How many loops and `switch`es were.
    loops: usize,
}

enum Step<'ast, 'arena> {
    Into(Node<'ast, 'arena>, Place),
    LeaveSite,
    LeaveFunction,
    LeaveLoop,
}

#[derive(Default)]
struct Sites {
    source: Text,
    sites: Vec<Site>,
    fixed: Vec<Fixed>,
    /// Where PHP refuses or warns of a mutant as it reads the file: each
    /// `break` in a `switch`, whose `continue` it warns of, and how
    /// many loops a `break` or `continue` leaves, which it counts.
    refused: HashSet<usize>,
    /// The sites, functions, and loops (`true` for a `switch`) around.
    open: Vec<usize>,
    functions: Vec<Function>,
    loops: Vec<bool>,
}

/// Whether a chain ends where one of its links finds null.
fn stops_at_null(chain: &Expression) -> bool {
    let mut link = chain;
    loop {
        link = match link {
            Expression::Access(Access::NullSafeProperty(_))
            | Expression::Call(Call::NullSafeMethod(_)) => return true,
            Expression::Access(Access::Property(access)) => access.object,
            Expression::Access(Access::StaticProperty(access)) => access.class,
            Expression::Access(Access::ClassConstant(access)) => access.class,
            Expression::ArrayAccess(access) => access.array,
            Expression::Call(Call::Method(call)) => call.object,
            Expression::Call(Call::StaticMethod(call)) => call.class,
            Expression::Call(Call::Function(call)) => call.function,
            _ => return false,
        };
    }
}

/// The place of what a chain goes on from.
fn base(place: Place, link: &Expression) -> Place {
    match place {
        Place::Reference | Place::Kept => Place::Kept,
        _ if stops_at_null(link) => Place::Reference,
        place => place,
    }
}

fn can_stand(expression: &Expression, place: Place) -> bool {
    let written = unparenthesized(expression);
    let variable = matches!(
        written,
        Expression::Variable(_)
            | Expression::ArrayAccess(_)
            | Expression::Access(
                Access::Property(_) | Access::NullSafeProperty(_) | Access::StaticProperty(_)
            )
    );
    let named = matches!(
        written,
        Expression::Identifier(_)
            | Expression::Self_(_)
            | Expression::Static(_)
            | Expression::Parent(_)
            | Expression::List(_)
            | Expression::ArrayAppend(_)
    );
    let reference = matches!(written, Expression::UnaryPrefix(unary)
        if matches!(unary.operator, UnaryPrefixOperator::Reference(_)));
    !named
        && !reference
        && match place {
            Place::Free => true,
            Place::Quiet => !variable,
            Place::Reference => !variable && !matches!(written, Expression::Call(_)),
            Place::Kept | Place::Nothing => false,
        }
}

/// Where what follows the brace of a block begins.
fn after(block: &impl HasSpan) -> Option<usize> {
    Some(range(block).0 + 1)
}

fn is(expression: &Expression, child: &Node) -> bool {
    range(expression) == range(child)
}

impl Sites {
    fn read<'ast, 'arena>(&mut self, program: &'ast Program<'arena>) {
        let mut steps = vec![Step::Into(Node::Program(program), Place::Free)];
        loop {
            let Some(step) = steps.pop() else {
                return;
            };
            match step {
                Step::LeaveSite => {
                    self.open.pop();
                }
                Step::LeaveFunction => {
                    self.functions.pop();
                }
                Step::LeaveLoop => {
                    self.loops.pop();
                }
                Step::Into(node, place) => {
                    if self.site(&node, place) {
                        steps.push(Step::LeaveSite);
                    }
                    if self.function(&node) {
                        steps.push(Step::LeaveFunction);
                    }
                    if self.repeats(&node) {
                        steps.push(Step::LeaveLoop);
                    }
                    self.once(&node);
                    let from = steps.len();
                    node.visit_children(|child| {
                        steps.push(Step::Into(child, self.inside(&node, place, &child)));
                    });
                    steps[from..].reverse();
                }
            }
        }
    }

    /// Notes a place that can be written twice, and says whether it is one.
    fn site(&mut self, node: &Node, place: Place) -> bool {
        let Some(function) = self.functions.last() else {
            return false;
        };
        let at = range(node);
        let statement = match node {
            Node::Expression(expression) if can_stand(expression, place) => false,
            Node::Statement(statement)
                if place != Place::Nothing
                    && !matches!(
                        statement,
                        Statement::Static(_) | Statement::Label(_) | Statement::EchoTag(_)
                    )
                    // Not one that `?>` ends.
                    && matches!(self.source[at.1 - 1], b';' | b'}') =>
            {
                true
            }
            _ => return false,
        };
        self.open.push(self.sites.len());
        self.sites.push(Site {
            range: at,
            statement,
            body: function.body,
            once: false,
        });
        true
    }

    fn function(&mut self, node: &Node) -> bool {
        let (body, by_reference) = match node {
            Node::Function(function) => (after(&function.body), function.ampersand.is_some()),
            Node::Closure(closure) => (after(&closure.body), closure.ampersand.is_some()),
            Node::ArrowFunction(function) => (None, function.ampersand.is_some()),
            Node::Method(method) => (after(&method.body), method.ampersand.is_some()),
            Node::PropertyHook(hook) => {
                let body = match &hook.body {
                    PropertyHookBody::Concrete(PropertyHookConcreteBody::Block(block)) => {
                        after(block)
                    }
                    _ => None,
                };
                (body, hook.ampersand.is_some())
            }
            _ => return false,
        };
        self.functions.push(Function {
            body,
            by_reference,
            sites: self.open.len(),
            loops: self.loops.len(),
        });
        true
    }

    /// Counts the turns of a loop, and says whether a `break` leaves this.
    fn repeats(&mut self, node: &Node) -> bool {
        let (body, colon) = match node {
            Node::Switch(_) => {
                self.loops.push(true);
                return true;
            }
            Node::For(node) => match &node.body {
                ForBody::Statement(body) => (Some(*body), None),
                ForBody::ColonDelimited(body) => (None, Some(range(&body.colon).1)),
            },
            Node::Foreach(node) => match &node.body {
                ForeachBody::Statement(body) => (Some(*body), None),
                ForeachBody::ColonDelimited(body) => (None, Some(range(&body.colon).1)),
            },
            Node::While(node) => match &node.body {
                WhileBody::Statement(body) => (Some(*body), None),
                WhileBody::ColonDelimited(body) => (None, Some(range(&body.colon).1)),
            },
            Node::DoWhile(node) => (Some(node.statement), None),
            _ => return false,
        };
        let begins = match body {
            Some(Statement::Block(block)) => Some(range(block).0 + 1),
            _ => colon,
        };
        self.fixed.extend(begins.map(|at| Fixed {
            range: (at, at),
            open: TURN,
            close: None,
        }));
        if let (None, Some(body)) = (begins, body) {
            self.fixed.push(Fixed {
                range: range(body),
                open: "{--\\PHPUnit_Supercov::$n||\\PHPUnit_Supercov::hang();",
                close: Some("}"),
            });
        }
        self.loops.push(false);
        true
    }

    /// What there can be only once, and what finds the variable of ours.
    fn once(&mut self, node: &Node) {
        match node {
            Node::Static(_) | Node::Label(_) => {
                let from = self.functions.last().map_or(0, |function| function.sites);
                for site in &self.open[from..] {
                    self.sites[*site].once = true;
                }
            }
            Node::Break(statement) => {
                let from = self.functions.last().map_or(0, |function| function.loops);
                if self.loops[from..].last() == Some(&true) {
                    self.refused.insert(range(*statement).0);
                }
                self.refused
                    .extend(statement.level.map(|level| range(level).0));
            }
            Node::Continue(statement) => {
                self.refused
                    .extend(statement.level.map(|level| range(level).0));
            }
            Node::FunctionCall(call) if calls(call.function, b"get_defined_vars") => {
                self.fixed.push(Fixed {
                    range: range(*call),
                    open: " \\PHPUnit_Supercov::v(",
                    close: Some(")"),
                });
            }
            _ => {}
        }
    }

    /// The place of a node's child.
    fn inside(&self, node: &Node, place: Place, child: &Node) -> Place {
        if place == Place::Nothing {
            return Place::Nothing;
        }
        let by_reference = |function: Option<&Function>| {
            if function.is_some_and(|function| function.by_reference) {
                Place::Reference
            } else {
                Place::Free
            }
        };
        // What an array is taken apart into is written to, its keys are not.
        let apart = if place == Place::Kept {
            Place::Kept
        } else {
            Place::Free
        };
        match node {
            // Which only say what kind of node follows.
            Node::Expression(_)
            | Node::Parenthesized(_)
            | Node::Variable(_)
            | Node::Access(_)
            | Node::Call(_)
            | Node::ForeachTarget(_) => place,
            Node::AttributeList(_)
            | Node::FunctionLikeParameter(_)
            | Node::PropertyConcreteItem(_)
            | Node::ClassLikeConstantItem(_)
            | Node::EnumCaseBackedItem(_)
            | Node::ConstantItem(_)
            | Node::StaticConcreteItem(_)
            | Node::DeclareItem(_)
            | Node::CompositeString(_) => Place::Nothing,
            Node::FunctionCall(call) => {
                if is(call.function, child) {
                    base(Place::Free, call.function)
                } else if calls(call.function, b"assert") {
                    // It says its condition's words where it fails.
                    Place::Nothing
                } else {
                    Place::Free
                }
            }
            Node::MethodCall(call) if is(call.object, child) => base(Place::Free, call.object),
            Node::NullSafeMethodCall(call) if is(call.object, child) => {
                base(Place::Free, call.object)
            }
            Node::PropertyAccess(access) if is(access.object, child) => base(place, access.object),
            Node::NullSafePropertyAccess(access) if is(access.object, child) => {
                base(place, access.object)
            }
            Node::ArrayAccess(access) if is(access.array, child) => base(place, access.array),
            Node::ArrayAppend(_)
            | Node::UnaryPostfix(_)
            | Node::NestedVariable(_)
            | Node::Unset(_)
            | Node::Global(_)
            | Node::Break(_)
            | Node::Continue(_)
            | Node::ForeachValueTarget(_)
            | Node::ForeachKeyValueTarget(_) => Place::Kept,
            Node::PositionalArgument(_) | Node::NamedArgument(_) => Place::Reference,
            Node::Instantiation(new) if is(new.class, child) => Place::Kept,
            Node::Binary(binary) => {
                if binary.operator.is_null_coalesce() && is(binary.lhs, child) {
                    Place::Quiet
                } else if binary.operator.is_instanceof() && is(binary.rhs, child) {
                    Place::Kept
                } else {
                    Place::Free
                }
            }
            Node::Assignment(assignment) => {
                if is(assignment.lhs, child) {
                    Place::Kept
                } else if takes_references(self, range(assignment.lhs)) {
                    Place::Reference
                } else {
                    Place::Free
                }
            }
            Node::UnaryPrefix(unary) => match unary.operator {
                UnaryPrefixOperator::Reference(_)
                | UnaryPrefixOperator::PreIncrement(_)
                | UnaryPrefixOperator::PreDecrement(_) => Place::Kept,
                _ => Place::Free,
            },
            Node::IssetConstruct(_) | Node::EmptyConstruct(_) => Place::Quiet,
            Node::Array(_)
            | Node::LegacyArray(_)
            | Node::List(_)
            | Node::ArrayElement(_)
            | Node::ValueArrayElement(_) => apart,
            Node::KeyValueArrayElement(element) if is(element.value, child) => apart,
            Node::Foreach(foreach) => {
                let target = match &foreach.target {
                    ForeachTarget::Value(target) => range(target.value),
                    ForeachTarget::KeyValue(target) => range(target.value),
                };
                if is(foreach.expression, child) && takes_references(self, target) {
                    Place::Reference
                } else {
                    Place::Free
                }
            }
            Node::Return(_)
            | Node::YieldValue(_)
            | Node::YieldPair(_)
            | Node::ArrowFunction(_)
            | Node::PropertyHookConcreteExpressionBody(_) => by_reference(self.functions.last()),
            // `throw` is an expression only since PHP 8.
            Node::ExpressionStatement(statement)
                if matches!(statement.expression, Expression::Throw(_)) =>
            {
                Place::Kept
            }
            _ => Place::Free,
        }
    }
}

/// Whether one of what values are given to is made a reference.
fn takes_references(sites: &Sites, (start, end): (usize, usize)) -> bool {
    sites.source[start..end].contains(&b'&')
}

/// A piece of code to put into the file.
struct Piece<'p> {
    at: usize,
    /// Of what goes to the same place: what ends there, the innermost first,
    /// then what is only there, then what begins, the outermost first.
    order: (u8, std::cmp::Reverse<usize>, u8),
    text: &'p [u8],
}

impl<'p> Piece<'p> {
    fn put(&self) -> ((usize, usize), &'p [u8]) {
        ((self.at, self.at), self.text)
    }
}

fn around<'p>(
    (start, end): (usize, usize),
    depth: u8,
    open: &'p [u8],
    close: &'p [u8],
) -> [Piece<'p>; 2] {
    let reverse = std::cmp::Reverse;
    [
        Piece {
            at: start,
            order: (2, reverse(end), depth),
            text: open,
        },
        Piece {
            at: end,
            order: (0, reverse(start), u8::MAX - depth),
            text: close,
        },
    ]
}

impl Fixed {
    fn pieces(&self) -> impl Iterator<Item = Piece<'_>> {
        let open = self.open.as_bytes();
        let [begins, ends] = around(self.range, 0, open, self.close.unwrap_or("").as_bytes());
        let begins = match self.close {
            Some(_) => begins,
            None => Piece {
                order: (1, std::cmp::Reverse(0), 1),
                ..begins
            },
        };
        [begins, ends].into_iter()
    }
}

/// `range` of `source` with `pieces` in it, and with `edit`.
fn composed(
    source: &[u8],
    range: (usize, usize),
    mut pieces: Vec<Piece>,
    edit: Option<&Edit>,
) -> Text {
    pieces.sort_by_key(|piece| (piece.at, piece.order));
    let mut written = Text::with_capacity(source.len() * 2);
    let mut at = range.0;
    // What goes to where the edit begins goes before it.
    let before = pieces.partition_point(|piece| edit.is_none_or(|edit| piece.at <= edit.range.0));
    let edit = edit.map(|edit| (edit.range, edit.text.as_slice()));
    let first = pieces[..before].iter().map(Piece::put);
    let last = pieces[before..].iter().map(Piece::put);
    for ((start, end), text) in first.chain(edit).chain(last) {
        written.extend_from_slice(&source[at..start]);
        written.extend_from_slice(text);
        at = end;
    }
    written.extend_from_slice(&source[at..range.1]);
    written
}

/// What one mutant changes.
struct Edit {
    range: (usize, usize),
    text: Text,
}

/// What of `fixed` is in `range` and not in what `edit` replaces.
fn kept<'f>(fixed: &'f [Fixed], within: (usize, usize), edit: &Edit) -> Vec<Piece<'f>> {
    let (start, end) = edit.range;
    fixed
        .iter()
        .filter(|fixed| {
            let (from, to) = fixed.range;
            let gone = |at: usize| start < at && at < end;
            // What is as long as the whole goes around it.
            within.0 <= from
                && to <= within.1
                && fixed.range != within
                && (fixed.close.is_some() || within.0 < from)
                && !gone(from)
                && !gone(to)
        })
        .flat_map(Fixed::pieces)
        .collect()
}

/// Code written on one line, if it can be.
pub(super) fn on_one_line(code: &[u8]) -> Option<Text> {
    let settings = LexerSettings {
        enable_short_tags: false,
    };
    let mut lexer = Lexer::scripting(Input::new(FileId::zero(), code), settings);
    let mut written = Text::with_capacity(code.len());
    let mut tokens = std::iter::from_fn(|| lexer.advance());
    tokens.try_for_each(|token| {
        let token = token.ok();
        token.and_then(|token| put_on_the_line(&token, &mut written))
    })?;
    Some(written)
}

fn put_on_the_line(token: &Token, written: &mut Text) -> Option<()> {
    {
        match token.kind {
            TokenKind::Whitespace
            | TokenKind::SingleLineComment
            | TokenKind::HashComment
            | TokenKind::MultiLineComment
            | TokenKind::DocBlockComment => {
                if written.last() != Some(&b' ') {
                    written.push(b' ');
                }
            }
            // The end of a document has a line of its own, and what is outside
            // PHP is printed as it is. The line of this one is another's.
            TokenKind::DocumentStart(_)
            | TokenKind::CloseTag
            | TokenKind::LineConstant
            | TokenKind::HaltCompiler => return None,
            _ if !token.value.contains(&b'\n') && !token.value.contains(&b'\r') => {
                written.extend_from_slice(token.value);
            }
            _ => match token.value {
                [b'\'', text @ .., b'\''] => doubly_quoted(text, written),
                text => return unbroken(text, written),
            },
        }
    }
    Some(())
}

/// What is between single quotes, between double ones.
fn doubly_quoted(text: &[u8], written: &mut Text) {
    written.push(b'"');
    let mut bytes = text.iter().copied().peekable();
    loop {
        let Some(byte) = bytes.next() else {
            return written.push(b'"');
        };
        let byte = match (byte, bytes.peek()) {
            (b'\\', Some(b'\\' | b'\'')) => bytes.next().unwrap_or(byte),
            _ => byte,
        };
        match byte {
            b'\n' => written.extend_from_slice(b"\\n"),
            b'\r' => written.extend_from_slice(b"\\r"),
            b'\\' | b'"' | b'$' => written.extend_from_slice(&[b'\\', byte]),
            byte => written.push(byte),
        }
    }
}

/// What is between double quotes, without its line breaks. None where one
/// follows a `\`, which stands for itself there.
fn unbroken(text: &[u8], written: &mut Text) -> Option<()> {
    let mut escaped = false;
    text.iter().try_for_each(|byte| {
        match byte {
            b'\n' | b'\r' if escaped => return None,
            b'\n' => written.extend_from_slice(b"\\n"),
            b'\r' => written.extend_from_slice(b"\\r"),
            byte => written.push(*byte),
        }
        escaped = *byte == b'\\' && !escaped;
        Some(())
    })
}

/// The mutants of a file by their place in its list.
pub(crate) struct FileMutants {
    /// The file as its parser is given it (`crate::php_reading`), which to
    /// PHP is the same.
    text: Text,
    mutants: Vec<Mutant>,
    /// What each is called.
    pub(crate) ids: Vec<String>,
}

/// A file with its mutants.
pub(crate) struct Switched {
    text: Text,
    fixed: Vec<Fixed>,
    /// The file with every switch, and where its loops count.
    pub(crate) code: Text,
    /// The number each mutant behind a switch has.
    pub(crate) numbers: BTreeMap<usize, u32>,
    /// What those change that have a file of their own.
    own: BTreeMap<usize, Edit>,
}

impl FileMutants {
    pub(super) fn of(file: &str, source: &[u8], classes: &Classes) -> Self {
        let (text, mutants) = mutants_of(file, source, classes);
        let ids = described(source, &mutants)
            .into_iter()
            .zip(&mutants)
            .map(|(described, mutant)| described.id(file, mutant.mutator))
            .collect();
        Self { text, mutants, ids }
    }

    /// The file with the mutants at `wanted`, numbered from `first`.
    pub(crate) fn switched(&self, wanted: &[usize], first: u32) -> Switched {
        let arena = bumpalo::Bump::new();
        let program = parse(&arena, "", &self.text);
        let mut found = Sites {
            source: self.text.clone(),
            ..Sites::default()
        };
        found.read(program);
        let Sites {
            sites,
            fixed,
            refused,
            ..
        } = found;
        let nested = Nested::of(&sites);
        // At each site, in the order of the file, the outermost first.
        let mut placed = BTreeMap::<usize, Vec<(usize, Text)>>::new();
        let mut own = BTreeMap::new();
        for index in wanted {
            let mutant = &self.mutants[*index];
            let edit = mutant.edited();
            let copy = nested
                .around(&sites, &edit)
                .filter(|_| mutant.can_be_switched(&self.text, &refused))
                .and_then(|place| {
                    let within = sites[nested.order[place]].range;
                    let pieces = kept(&fixed, within, &edit);
                    let code = composed(&self.text, within, pieces, Some(&edit));
                    Some((place, on_one_line(&code)?))
                });
            match copy {
                Some((place, code)) => placed.entry(place).or_default().push((*index, code)),
                None => {
                    own.insert(*index, edit);
                }
            }
        }
        let mut numbers = BTreeMap::new();
        let mut next = first;
        let mut written = Vec::new();
        let mut bodies = Vec::new();
        let mut lines = BTreeMap::<usize, (u32, u32, usize)>::new();
        for (place, copies) in placed {
            let site = &sites[nested.order[place]];
            if copies.iter().map(|(_, code)| code.len()).sum::<usize>() > LONGEST {
                let edits = copies.into_iter();
                own.extend(edits.map(|(index, _)| (index, self.mutants[index].edited())));
                continue;
            }
            let active = site.active();
            bodies.extend(site.body);
            written.push((site.range, 2, site.switch(active, next, &copies)));
            let count = copies.len() as u32;
            if let Some(line) = nested.line(&sites, &self.text, place) {
                let line = lines.entry(line).or_insert((next, next, 0));
                *line = (line.0, next + count - 1, line.2 + 1);
            }
            numbers.extend(copies.into_iter().map(|(index, _)| index).zip(next..));
            next += count;
        }
        for (place, (from, to, switches)) in lines {
            let site = &sites[nested.order[place]];
            let nothing = Edit {
                range: (site.range.0, site.range.0),
                text: Text::new(),
            };
            let pieces = kept(&fixed, site.range, &nothing);
            let plain = on_one_line(&composed(&self.text, site.range, pieces, None));
            if let (true, Some(plain)) = (switches >= WORTH_ASKING, plain) {
                bodies.extend(site.body);
                written.push((site.range, 1, site.asked_once(from, to, &plain)));
            }
        }
        bodies.sort_unstable();
        bodies.dedup();
        let local = format!("{LOCAL}={ACTIVE};");
        let mut pieces = fixed.iter().flat_map(Fixed::pieces).collect::<Vec<_>>();
        pieces.extend(bodies.into_iter().map(|at| Piece {
            at,
            order: (1, std::cmp::Reverse(0), 0),
            text: local.as_bytes(),
        }));
        for (range, depth, (open, close)) in &written {
            pieces.extend(around(*range, *depth, open, close));
        }
        Switched {
            code: composed(&self.text, (0, self.text.len()), pieces, None),
            text: self.text.clone(),
            fixed,
            numbers,
            own,
        }
    }
}

impl Switched {
    /// The file with one of its mutants and no switch, if that is how the
    /// mutant is tested.
    pub(crate) fn alone(&self, index: usize) -> Option<Text> {
        let edit = self.own.get(&index)?;
        let whole = (0, self.text.len());
        let pieces = kept(&self.fixed, whole, edit);
        Some(composed(&self.text, whole, pieces, Some(edit)))
    }
}

impl Mutant {
    fn edited(&self) -> Edit {
        Edit {
            range: self.read,
            text: self.text.clone(),
        }
    }

    /// Whether PHP takes it beside the code it replaces.
    fn can_be_switched(&self, text: &[u8], refused: &HashSet<usize>) -> bool {
        let gone = &text[self.read.0..self.read.1];
        let yields = |code: &[u8]| {
            code.windows(5)
                .any(|word| word.eq_ignore_ascii_case(b"yield"))
        };
        // A function that has a `yield` anywhere is a generator.
        (!yields(gone) || yields(&self.text)) && !refused.contains(&self.read.0)
    }
}

impl Site {
    fn active(&self) -> &'static str {
        if self.body.is_some() { LOCAL } else { ACTIVE }
    }

    /// What goes before and after the code here so that its switches, which
    /// have the numbers `first` to `last`, are looked at only for one of
    /// those: for any other mutant the code is `plain`.
    fn asked_once(&self, first: u32, last: u32, plain: &[u8]) -> (Text, Text) {
        let active = self.active();
        let any = format!("{active}>={first}&&{active}<={last}");
        let (open, between, close) = match self.statement {
            true => (format!("{{if({any}){{"), "}else{", "}}"),
            false => (format!("({any}?("), "):(", "))"),
        };
        let close = [between.as_bytes(), plain, close.as_bytes()].concat();
        (open.into_bytes(), close)
    }

    /// What goes before and after the code here to have each of `copies` in
    /// its place where its number is on, counted from `first`.
    fn switch(&self, active: &str, first: u32, copies: &[(usize, Text)]) -> (Text, Text) {
        // Where there are several, most of the time one question is enough.
        let several = copies.len() > 2;
        let last = first + copies.len() as u32 - 1;
        let any = format!("{active}>={first}&&{active}<={last}");
        let mut open = match (self.statement, several) {
            (true, true) => format!("{{if({any}){{"),
            (true, false) => "{".to_owned(),
            (false, true) => format!("({any}?"),
            (false, false) => String::new(),
        }
        .into_bytes();
        (first..).zip(copies).for_each(|(number, (_, code))| {
            let (before, after) = match self.statement {
                true => (format!("if({active}==={number}){{"), "}else "),
                false => (format!("({active}==={number}?("), "):"),
            };
            open.extend_from_slice(before.as_bytes());
            open.extend_from_slice(code);
            open.extend_from_slice(after.as_bytes());
        });
        let ends = ")".repeat(copies.len());
        let (between, close) = match (self.statement, several) {
            (true, true) => ("{}}else{".to_owned(), "}}".to_owned()),
            (true, false) => ("{".to_owned(), "}}".to_owned()),
            (false, true) => (format!("0{ends}:("), "))".to_owned()),
            (false, false) => ("(".to_owned(), format!("){ends}")),
        };
        open.extend_from_slice(between.as_bytes());
        (open, close.into_bytes())
    }
}

/// The sites as they are in each other.
struct Nested {
    /// Each by where it begins, the outermost first.
    order: Vec<usize>,
    /// The place in `order` of the one around each.
    outer: Vec<Option<usize>>,
}

impl Nested {
    fn of(sites: &[Site]) -> Self {
        let mut order = (0..sites.len()).collect::<Vec<_>>();
        order.sort_by_key(|site| {
            (
                sites[*site].range.0,
                std::cmp::Reverse(sites[*site].range.1),
            )
        });
        let mut open = Vec::<usize>::new();
        let outer = order.iter().enumerate().map(|(place, site)| {
            let end = sites[*site].range.1;
            while open
                .pop_if(|outer| sites[order[*outer]].range.1 < end)
                .is_some()
            {}
            let outer = open.last().copied();
            open.push(place);
            outer
        });
        let outer = outer.collect();
        Self { order, outer }
    }

    /// The largest site around one that is written on the same line and can
    /// be there twice.
    fn line(&self, sites: &[Site], text: &[u8], place: usize) -> Option<usize> {
        let fits = |place: &usize| {
            let site = &sites[self.order[*place]];
            let (start, end) = site.range;
            !site.once && !text[start..end].contains(&b'\n')
        };
        std::iter::successors(Some(place), |place| self.outer[*place])
            .filter(fits)
            .last()
    }

    /// The smallest site that holds all of what is changed, and still has
    /// something in it.
    fn around(&self, sites: &[Site], edit: &Edit) -> Option<usize> {
        let (start, end) = edit.range;
        let nothing = edit.text.trim_ascii().is_empty();
        let mut place = self
            .order
            .partition_point(|site| sites[*site].range.0 <= start)
            .checked_sub(1);
        while let Some(at) = place {
            let site = &sites[self.order[at]];
            let empty = nothing && edit.range == site.range;
            // What is only put in goes before something that is here.
            if !site.once && !empty && end.max(start + 1) <= site.range.1 {
                break;
            }
            place = self.outer[at];
        }
        place
    }
}
