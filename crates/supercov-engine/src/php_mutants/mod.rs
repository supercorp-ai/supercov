//! The mutants of PHP code: what Infection changes by default, by its rules
//! and under its names (`docs/design/php-mutation.md`).
//!
//! Infection reads PHP-Parser's tree and prints the changed part anew. This
//! reads the tree coverage is measured with, and a mutant is one stretch of
//! the source replaced: all else stays as it is written.
//!
//! Infection leaves alone what is in no class. Functions outside classes,
//! what a script's closures do and the hooks of properties are mutated here
//! as well.

mod classes;
mod operators;
pub(crate) mod schemata;
mod statements;
#[cfg(test)]
mod tests;
mod tree;
mod values;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use mago_syntax::ast::{
    ConstantAccess, Expression, Hint, Literal, Node, Program, TriviaKind, UnaryPostfixOperator,
};

use self::classes::Classes;
pub(crate) use self::classes::{Composer, Names};
use self::tree::{Around, Text, fitted};
use crate::coverage_analysis::PointKind;
use crate::mutant_list::{CandidateMutant, ListedMutants, MutantOperator, MutantsFile};
use crate::php_instrumenter::{
    PhpFileObligations, build_php_obligations, parse, range, unparenthesized,
};
use crate::php_reading::{Reading, unended};

/// The tool whose mutants these are.
pub const MUTANT_SET: &str = "infection@0.35.16";

/// PHP's name in a mutant list.
pub const PHP: &str = "php";

/// The mutators that put another operator, or another word, in the place of
/// one, which is then a mutant's descriptor.
const SWAPS: [&str; 42] = [
    "AssignCoalesce",
    "Assignment",
    "AssignmentEqual",
    "BitwiseAnd",
    "BitwiseOr",
    "BitwiseXor",
    "Decrement",
    "DivEqual",
    "Division",
    "Equal",
    "Exponentiation",
    "GreaterThan",
    "GreaterThanNegotiation",
    "GreaterThanOrEqualTo",
    "GreaterThanOrEqualToNegotiation",
    "Identical",
    "Increment",
    "LessThan",
    "LessThanNegotiation",
    "LessThanOrEqualTo",
    "LessThanOrEqualToNegotiation",
    "LogicalAnd",
    "LogicalLowerAnd",
    "LogicalLowerOr",
    "LogicalOr",
    "Minus",
    "MinusEqual",
    "ModEqual",
    "Modulus",
    "MulEqual",
    "Multiplication",
    "NotEqual",
    "NotIdentical",
    "NullSafeMethodCall",
    "NullSafePropertyCall",
    "Plus",
    "PlusEqual",
    "PowEqual",
    "ProtectedVisibility",
    "PublicVisibility",
    "ShiftLeft",
    "ShiftRight",
];

/// Whether a mutant of this name that says which operator it changes has the
/// new one as its descriptor.
pub(crate) fn swaps(mutator: &str) -> bool {
    SWAPS.contains(&mutator)
}

/// How a mutant is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// With another operator, or another word, in place of the one here.
    Operator((usize, usize), &'static str),
    /// As this code.
    Code(Text),
    /// As code that is gone.
    Removed,
}

/// A mutant: one stretch of the source replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mutant {
    mutator: &'static str,
    /// The code it is shown at.
    at: (usize, usize),
    kind: Kind,
    edit: (usize, usize),
    /// `edit` where the parser was given it (`crate::php_reading`).
    read: (usize, usize),
    text: Text,
}

/// What a mutant's rule asks of the function it is in.
#[derive(Clone, Copy)]
struct Function<'ast, 'arena> {
    /// Not a closure or an arrow function.
    named: bool,
    method: bool,
    /// Whether it gives back what its one expression comes to.
    arrow: bool,
    returns: Option<&'ast Hint<'arena>>,
}

impl Function<'_, '_> {
    /// Whether it says it gives back exactly this built-in type.
    fn returns(&self, name: &str) -> bool {
        match self.returns {
            Some(Hint::Array(_)) => name == "array",
            Some(
                Hint::Void(hint)
                | Hint::Float(hint)
                | Hint::Bool(hint)
                | Hint::Integer(hint)
                | Hint::String(hint)
                | Hint::Object(hint),
            ) => hint.value.eq_ignore_ascii_case(name.as_bytes()),
            _ => false,
        }
    }
}

struct Class {
    /// The names, in full, of what it extends and implements.
    parents: Vec<String>,
    is_final: bool,
}

/// What the comments before a token leave out, from there to the end of what
/// begins there.
#[derive(Debug, Default)]
struct Ignored {
    all: bool,
    mutators: Vec<String>,
}

/// Reads a file from its start to its end, and makes its mutants.
struct Walker<'s, 'ast, 'arena> {
    source: &'s [u8],
    declared: &'s Classes,
    names: Names,
    around: Around<'ast, 'arena>,
    functions: Vec<Function<'ast, 'arena>>,
    classes: Vec<Class>,
    /// Whether the file says `strict_types=1`.
    strict: bool,
    comments: HashMap<usize, Ignored>,
    ignored: Vec<String>,
    mutants: Vec<Mutant>,
    /// Each `yield` and `print` that ends before the parser had it end.
    unended: Vec<(usize, usize)>,
    /// The mutant of the last statement read that is one only if another
    /// follows, for the function being read and each around it.
    waiting: Vec<Option<Mutant>>,
}

/// A node to go into, or out of again with what was ignored before.
enum Step<'ast, 'arena> {
    Into(Node<'ast, 'arena>),
    OutOf(Node<'ast, 'arena>, usize),
}

/// What `\true` and `\false` are: without the `\` they are literals.
fn root_boolean(constant: &ConstantAccess) -> Option<bool> {
    let name = constant.name.value().strip_prefix(b"\\")?;
    if name.eq_ignore_ascii_case(b"true") {
        Some(true)
    } else {
        name.eq_ignore_ascii_case(b"false").then_some(false)
    }
}

fn is_null(expression: &Expression) -> bool {
    match unparenthesized(expression) {
        Expression::Literal(Literal::Null(_)) => true,
        Expression::ConstantAccess(constant) => {
            constant.name.value().eq_ignore_ascii_case(b"\\null")
        }
        _ => false,
    }
}

/// Whether PHP-Parser's tree has a statement here.
fn is_statement(node: &Node) -> bool {
    matches!(
        node,
        Node::Namespace(_)
            | Node::Use(_)
            | Node::Class(_)
            | Node::AnonymousClass(_)
            | Node::Trait(_)
            | Node::Enum(_)
            | Node::TraitUse(_)
            | Node::ClassLikeConstant(_)
            | Node::Property(_)
            | Node::EnumCase(_)
            | Node::Block(_)
            | Node::Constant(_)
            | Node::Declare(_)
            | Node::Goto(_)
            | Node::Label(_)
            | Node::Try(_)
            | Node::TryCatchClause(_)
            | Node::TryFinallyClause(_)
            | Node::Foreach(_)
            | Node::For(_)
            | Node::While(_)
            | Node::DoWhile(_)
            | Node::Continue(_)
            | Node::Break(_)
            | Node::Switch(_)
            | Node::SwitchExpressionCase(_)
            | Node::SwitchDefaultCase(_)
            | Node::If(_)
            | Node::IfStatementBodyElseIfClause(_)
            | Node::IfStatementBodyElseClause(_)
            | Node::IfColonDelimitedBodyElseIfClause(_)
            | Node::IfColonDelimitedBodyElseClause(_)
            | Node::Return(_)
            | Node::ExpressionStatement(_)
            | Node::Echo(_)
            | Node::EchoTag(_)
            | Node::Inline(_)
            | Node::Global(_)
            | Node::Static(_)
            | Node::Unset(_)
    )
}

/// What a comment says of Infection.
fn ignored(comment: &[u8], found: &mut Ignored) {
    let comment = String::from_utf8_lossy(comment);
    found.all |= comment.contains("@infection-ignore-all");
    let said = comment.split("@infection-ignore").skip(1);
    let named = said.filter(|rest| {
        rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n']) || rest.starts_with("*/")
    });
    for rest in named {
        let line = rest.split(['\r', '\n']).next().unwrap_or_default();
        let names = line.split("*/").next().unwrap_or_default();
        found.mutators.extend(
            names
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
        );
    }
}

/// What a file's comments leave out, by where the token begins that each
/// stands before.
fn comments(source: &[u8], program: &Program) -> HashMap<usize, Ignored> {
    let mut found = HashMap::<usize, Ignored>::new();
    // From the last: what stands before a token ends where it begins.
    let (mut token, mut from) = (source.len(), source.len());
    program.trivia.iter().rev().for_each(|trivia| {
        let (start, end) = range(trivia);
        if end != from {
            token = end;
        }
        from = start;
        if trivia.kind != TriviaKind::WhiteSpace {
            ignored(&source[start..end], found.entry(token).or_default());
        }
    });
    found
}

impl<'s, 'ast, 'arena> Walker<'s, 'ast, 'arena> {
    fn new(source: &'s [u8], program: &'ast Program<'arena>, declared: &'s Classes) -> Self {
        Self {
            source,
            declared,
            names: Names::default(),
            around: Around::default(),
            functions: Vec::new(),
            classes: Vec::new(),
            strict: false,
            comments: comments(source, program),
            ignored: Vec::new(),
            mutants: Vec::new(),
            unended: Vec::new(),
            waiting: vec![None],
        }
    }

    /// The mutants, unless a `yield` or a `print` has to be told where it ends.
    fn walk(mut self, program: &'ast Program<'arena>) -> Result<Vec<Mutant>, Vec<(usize, usize)>> {
        let mut steps = vec![Step::Into(Node::Program(program))];
        loop {
            match steps.pop() {
                None if self.unended.is_empty() => return Ok(self.mutants),
                None => return Err(self.unended),
                Some(Step::OutOf(node, ignored)) => {
                    self.leave(&node);
                    self.ignored.truncate(ignored);
                }
                Some(Step::Into(node)) => {
                    let ignored = self.ignored.len();
                    if self.enter(node) {
                        steps.push(Step::OutOf(node, ignored));
                        let from = steps.len();
                        node.visit_children(|child| steps.push(Step::Into(child)));
                        steps[from..].reverse();
                    }
                }
            }
        }
    }

    /// Reads a node, and says whether what is in it is to be read.
    fn enter(&mut self, node: Node<'ast, 'arena>) -> bool {
        let runs_nothing = match node {
            Node::Interface(_) => true,
            Node::Method(method) => method.is_abstract(),
            _ => false,
        };
        if runs_nothing {
            return false;
        }
        if let Some(comments) = self.comments.get(&range(&node).0) {
            if comments.all {
                return false;
            }
            self.ignored.extend_from_slice(&comments.mutators);
        }
        if let Node::Expression(expression) = node {
            self.unended.extend(unended(expression));
        }
        self.names.read(&node);
        if is_statement(&node) {
            let followed = self.waiting.last_mut().and_then(Option::take);
            self.mutants.extend(followed);
        }
        if !self.functions.is_empty() {
            self.read(node);
        }
        let function = match node {
            Node::Declare(declare) => {
                let mut strict = declare
                    .items
                    .iter()
                    .filter(|item| item.name.value == b"strict_types");
                self.strict |= strict.any(|item| self.source_of(item.value) == b"1");
                None
            }
            Node::Class(class) => {
                self.classes.push(Class {
                    parents: self
                        .names
                        .above(class.extends.as_ref(), class.implements.as_ref()),
                    is_final: class.modifiers.iter().any(|modifier| modifier.is_final()),
                });
                None
            }
            Node::AnonymousClass(class) => {
                self.classes.push(Class {
                    parents: self
                        .names
                        .above(class.extends.as_ref(), class.implements.as_ref()),
                    is_final: false,
                });
                None
            }
            Node::Trait(_) => {
                self.classes.push(Class {
                    parents: Vec::new(),
                    is_final: false,
                });
                None
            }
            Node::Enum(class) => {
                self.classes.push(Class {
                    parents: self.names.above(None, class.implements.as_ref()),
                    is_final: true,
                });
                None
            }
            Node::Method(method) => {
                self.method(method);
                Some(Function {
                    named: true,
                    method: true,
                    arrow: false,
                    returns: method.return_type_hint.as_ref().map(|hint| &hint.hint),
                })
            }
            Node::Function(function) => Some(Function {
                named: true,
                method: false,
                arrow: false,
                returns: function.return_type_hint.as_ref().map(|hint| &hint.hint),
            }),
            Node::Closure(closure) => Some(Function {
                named: false,
                method: false,
                arrow: false,
                returns: closure.return_type_hint.as_ref().map(|hint| &hint.hint),
            }),
            Node::ArrowFunction(function) => Some(Function {
                named: false,
                method: false,
                arrow: true,
                returns: function.return_type_hint.as_ref().map(|hint| &hint.hint),
            }),
            Node::PropertyHook(hook) => {
                // What `get` gives back is what the property holds.
                let hint = self.around.parents().find_map(|node| match node {
                    Node::HookedProperty(property) => Some(property.hint.as_ref()),
                    _ => None,
                });
                let property = hint.flatten();
                let gets = hook.name.value.eq_ignore_ascii_case(b"get");
                Some(Function {
                    named: true,
                    method: false,
                    arrow: false,
                    returns: property.filter(|_| gets),
                })
            }
            _ => None,
        };
        if let Some(function) = function {
            self.functions.push(function);
            self.waiting.push(None);
        }
        self.around.enter(node);
        true
    }

    fn leave(&mut self, node: &Node<'ast, 'arena>) {
        self.around.leave();
        match node {
            Node::Class(_) | Node::AnonymousClass(_) | Node::Trait(_) | Node::Enum(_) => {
                self.classes.pop();
            }
            Node::Method(_) | Node::Function(_) => {
                self.functions.pop();
                self.waiting.pop();
                // Infection takes what is declared in a function for the end
                // of what it does.
                self.waiting.last_mut().map(Option::take);
            }
            Node::Closure(_) | Node::ArrowFunction(_) | Node::PropertyHook(_) => {
                self.functions.pop();
                self.waiting.pop();
            }
            _ => {}
        }
    }

    fn read(&mut self, node: Node<'ast, 'arena>) {
        match node {
            Node::Binary(binary) => self.binary(binary),
            Node::UnaryPrefix(unary) => self.prefix(unary),
            Node::UnaryPostfix(unary) => {
                let (mutator, to) = match unary.operator {
                    UnaryPostfixOperator::PostIncrement(_) => ("Increment", "--"),
                    UnaryPostfixOperator::PostDecrement(_) => ("Decrement", "++"),
                };
                self.step(mutator, range(unary), range(&unary.operator), to);
            }
            Node::Assignment(assignment) => self.assignment(assignment),
            Node::Conditional(conditional) => self.conditional(conditional),
            Node::Literal(Literal::Integer(integer)) => self.integer(integer),
            Node::Literal(Literal::Float(float)) => self.float(float),
            Node::Literal(Literal::True(literal)) => self.boolean(range(literal), true),
            Node::Literal(Literal::False(literal)) => self.boolean(range(literal), false),
            Node::ConstantAccess(constant) => {
                if let Some(value) = root_boolean(constant) {
                    self.boolean(range(constant), value);
                }
            }
            Node::FunctionCall(call) => self.call(call),
            Node::FunctionPartialApplication(call) => self.partial(call),
            Node::KeyValueArrayElement(item) => self.item(item),
            Node::VariadicArrayElement(item) => self.spread(item),
            Node::Array(array) => {
                let end = range(&array.right_bracket).0;
                self.array(node, array.elements.as_slice(), end);
            }
            Node::LegacyArray(array) => {
                let end = range(&array.right_parenthesis).0;
                self.array(node, array.elements.as_slice(), end);
            }
            Node::YieldPair(pair) => self.pair(pair),
            Node::Return(statement) => self.returned(statement),
            Node::ExpressionStatement(statement) => self.statement(statement),
            Node::While(statement) => self.while_loop(statement),
            Node::DoWhile(statement) => self.do_while_loop(statement),
            Node::For(statement) => self.for_loop(statement),
            Node::Foreach(statement) => self.foreach_loop(statement),
            Node::If(statement) => self.condition("IfNegation", statement.condition),
            Node::IfStatementBodyElseIfClause(clause) => {
                self.condition("ElseIfNegation", clause.condition);
            }
            Node::IfColonDelimitedBodyElseIfClause(clause) => {
                self.condition("ElseIfNegation", clause.condition);
            }
            Node::Switch(statement) => self.switch(statement),
            Node::Match(expression) => self.choose(expression),
            Node::Try(statement) => self.attempt(statement),
            Node::Break(statement) => {
                self.leave_loop("Break_", statement, statement.level, "continue");
            }
            Node::Continue(statement) => {
                self.leave_loop("Continue_", statement, statement.level, "break");
            }
            Node::Throw(throw) => self.throw(throw),
            Node::Clone(clone) => self.copy(clone),
            Node::NullSafeMethodCall(call) => {
                self.unsafely("NullSafeMethodCall", call, &call.question_mark_arrow);
            }
            Node::NullSafePropertyAccess(access) => {
                self.unsafely("NullSafePropertyCall", access, &access.question_mark_arrow);
            }
            _ => {}
        }
    }

    /// The function a `return` here gives back from, or what an arrow
    /// function in it is written in.
    fn scope(&self) -> Option<Function<'ast, 'arena>> {
        self.functions
            .iter()
            .rev()
            .find(|function| !function.arrow)
            .copied()
    }

    /// The method or the function with a name that is around.
    fn named_scope(&self) -> Option<Function<'ast, 'arena>> {
        self.functions
            .iter()
            .rev()
            .find(|function| function.named)
            .copied()
    }

    fn source_of(&self, node: &impl mago_span::HasSpan) -> &'s [u8] {
        let (start, end) = range(node);
        &self.source[start..end]
    }

    // How a rule says what it changes.

    fn made(
        &self,
        mutator: &'static str,
        at: (usize, usize),
        kind: Kind,
        edit: (usize, usize),
        text: Text,
    ) -> Option<Mutant> {
        let ignored = self.ignored.iter().any(|name| name == mutator);
        (!ignored).then_some(Mutant {
            mutator,
            at,
            kind,
            edit,
            read: edit,
            text,
        })
    }

    fn found(
        &mut self,
        mutator: &'static str,
        at: (usize, usize),
        kind: Kind,
        edit: (usize, usize),
        text: Text,
    ) {
        let made = self.made(mutator, at, kind, edit, text);
        self.mutants.extend(made);
    }

    /// Code in place of what is at `at`.
    fn found_at(&mut self, mutator: &'static str, at: (usize, usize), text: Text) {
        self.found(mutator, at, Kind::Code(text.clone()), at, text);
    }

    /// An expression in place of the one being read, which is at `whole`.
    fn instead(
        &mut self,
        mutator: &'static str,
        whole: (usize, usize),
        text: &[u8],
        tightness: u8,
    ) {
        let written = self.fit(whole.0, text, tightness);
        self.found(mutator, whole, Kind::Code(text.to_vec()), whole, written);
    }

    /// An expression as it has to be written in place of the one at `at`.
    fn fit(&self, at: usize, text: &[u8], tightness: u8) -> Text {
        fitted(text, tightness, self.around.place(at))
    }

    fn removed(&mut self, mutator: &'static str, at: (usize, usize), edit: (usize, usize)) {
        self.found(mutator, at, Kind::Removed, edit, Text::new());
    }

    /// The statement being read, left out if another follows it.
    fn if_more_follows(
        &mut self,
        mutator: &'static str,
        whole: (usize, usize),
        edit: (usize, usize),
    ) {
        let made = self.made(mutator, whole, Kind::Removed, edit, Text::new());
        *self.waiting.last_mut().expect("it is in a function") = made;
    }
}

/// Whether two bytes beside each other are read as one word, or could be as
/// one operator.
fn joined(left: Option<&u8>, right: Option<&u8>) -> bool {
    let word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte >= 0x80;
    let operator = |byte: &u8| b"+-*/%.<>=&|!?:^~@".contains(byte);
    let both = |is: &dyn Fn(&u8) -> bool| left.is_some_and(is) && right.is_some_and(is);
    both(&word) || both(&operator)
}

impl Mutant {
    /// Gives its places as the file has them.
    fn put_back(&mut self, reading: &Reading) {
        let place = |(start, end)| (reading.place(start), reading.place(end));
        self.at = place(self.at);
        self.edit = place(self.edit);
        if let Kind::Operator(token, _) = &mut self.kind {
            *token = place(*token);
        }
    }

    /// Keeps the new code from running into what stands beside it.
    fn set_apart(&mut self, source: &[u8]) {
        let before = self.edit.0.checked_sub(1).map(|at| &source[at]);
        let after = source.get(self.edit.1);
        if self.text.is_empty() {
            if joined(before, after) {
                self.text.push(b' ');
            }
            return;
        }
        let ends = joined(self.text.last(), after);
        if joined(before, self.text.first()) {
            self.text.insert(0, b' ');
        }
        if ends {
            self.text.push(b' ');
        }
    }

    /// The least that has to be replaced to make the same code.
    fn change<'m>(&'m self, source: &[u8]) -> (usize, usize, &'m [u8]) {
        let (start, end) = self.edit;
        let (old, new) = (&source[start..end], self.text.as_slice());
        let same = |(old, new): &(&u8, &u8)| old == new;
        let before = old.iter().zip(new).take_while(same).count();
        let (old, new) = (&old[before..], &new[before..]);
        let after = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(same)
            .count();
        (start + before, end - after, &new[..new.len() - after])
    }

    /// What it puts in the place of what is shown: with the place and the
    /// mutator, its name.
    fn descriptor(&self) -> String {
        let text = match &self.kind {
            Kind::Operator(_, to) => return (*to).to_owned(),
            Kind::Removed => return "removed".to_owned(),
            Kind::Code(text) => String::from_utf8_lossy(text),
        };
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.chars().count() <= 40 {
            return flat;
        }
        let digest = crate::stable_ids::digest(&[&flat]);
        let start = flat.chars().take(32).collect::<String>();
        format!("{start}…{}", &digest[..8])
    }
}

/// What the parser is given of a file (`crate::php_reading`), and the file's
/// mutants in the order they are numbered in. Of two that make the same code,
/// one.
fn mutants_of(file: &str, source: &[u8], classes: &Classes) -> (Text, Vec<Mutant>) {
    let mut reading = Reading::of(source);
    let mut mutants = loop {
        let arena = bumpalo::Bump::new();
        let program = parse(&arena, file, &reading.text);
        match Walker::new(&reading.text, program, classes).walk(program) {
            Ok(mutants) => break mutants,
            Err(unended) => reading = reading.closed(&unended),
        }
    };
    for mutant in &mut mutants {
        mutant.put_back(&reading);
        mutant.set_apart(source);
    }
    mutants.sort_by_key(|mutant| (mutant.at.0, std::cmp::Reverse(mutant.at.1)));
    let mut seen = HashSet::new();
    mutants.retain(|mutant| {
        let (start, end, text) = mutant.change(source);
        (start != end || !text.is_empty()) && seen.insert((start, end, text.to_vec()))
    });
    (reading.text.into_owned(), mutants)
}

/// A mutant's name and place in a list, the place as lines and columns.
struct Described {
    start: (u32, u32),
    end: (u32, u32),
    /// Its descriptor, with a number if another at the same place has it.
    replacement: String,
}

impl Described {
    /// What a mutant in `file` is called.
    fn id(&self, file: &str, mutator: &str) -> String {
        crate::mutant_list::spelled_id(file, self.start, self.end, mutator, &self.replacement)
    }
}

fn described(source: &[u8], mutants: &[Mutant]) -> Vec<Described> {
    let lines = std::iter::once(0)
        .chain(memchr::memchr_iter(b'\n', source).map(|at| at + 1))
        .collect::<Vec<_>>();
    let position = |at: usize| {
        let line = lines.partition_point(|start| *start <= at);
        (line as u32, (at - lines[line - 1] + 1) as u32)
    };
    let mut seen = HashMap::new();
    mutants
        .iter()
        .map(|mutant| {
            let descriptor = mutant.descriptor();
            let count = seen
                .entry((mutant.at, mutant.mutator, descriptor.clone()))
                .and_modify(|count| *count += 1)
                .or_insert(1);
            Described {
                start: position(mutant.at.0),
                end: position(mutant.at.1),
                replacement: match count {
                    1 => descriptor,
                    count => format!("{descriptor}#{count}"),
                },
            }
        })
        .collect()
}

/// A file's statements and functions, gone through from its start.
struct Points<'p> {
    /// What begins later, the next one last.
    ahead: Vec<&'p (String, PointKind, usize, usize)>,
    /// What has begun, each in the one before it.
    begun: Vec<&'p (String, PointKind, usize, usize)>,
}

impl<'p> Points<'p> {
    fn of(obligations: &'p PhpFileObligations) -> Self {
        let mut ahead = obligations.point_spans.iter().collect::<Vec<_>>();
        ahead.sort_by_key(|(_, _, start, end)| (std::cmp::Reverse(*start), *end));
        Self {
            ahead,
            begun: Vec::new(),
        }
    }

    /// The innermost function around what is at `at`, and the innermost
    /// statement around it in that function: what declares the function ran
    /// as the file was loaded. Asked in the order of the starts.
    fn around(&mut self, at: (usize, usize)) -> (Option<String>, Option<String>) {
        while let Some(next) = self.ahead.pop_if(|(_, _, start, _)| *start <= at.0) {
            let inside = |(_, _, _, end): &&(String, PointKind, usize, usize)| next.2 < *end;
            let within = self.begun.iter().rposition(inside);
            self.begun.truncate(within.map_or(0, |last| last + 1));
            self.begun.push(next);
        }
        let mut statement = None;
        let begun = self.begun.iter().rev();
        let mut around = begun.filter(|(_, _, _, end)| *end >= at.1);
        let function = around.find(|(id, kind, _, _)| {
            let found = *kind == PointKind::Function;
            if !found {
                statement.get_or_insert_with(|| id.clone());
            }
            found
        });
        (statement, function.map(|(id, ..)| id.clone()))
    }
}

/// A file's mutants as `mutants.json` lists them, each with the innermost
/// statement and function of `obligations` around it.
fn candidates(
    file: &str,
    source: &[u8],
    obligations: &PhpFileObligations,
    classes: &Classes,
) -> Vec<CandidateMutant> {
    let mut points = Points::of(obligations);
    let text = |(start, end): (usize, usize)| String::from_utf8_lossy(&source[start..end]);
    let (_, mutants) = mutants_of(file, source, classes);
    let described = described(source, &mutants);
    mutants
        .into_iter()
        .zip(described)
        .map(|(mutant, described)| {
            let (statement, function) = points.around(mutant.at);
            CandidateMutant {
                log_only: false,
                id: String::new(),
                mutator: mutant.mutator.to_owned(),
                replacement: described.replacement,
                start: described.start,
                end: described.end,
                original: text(mutant.at).into_owned(),
                probe: None,
                operator: match mutant.kind {
                    Kind::Operator(token, _) => Some(MutantOperator {
                        text: text(token).into_owned(),
                        at: text((mutant.at.0, token.0)).len(),
                    }),
                    _ => None,
                },
                value_used: false,
                effects: false,
                statement,
                function,
                decision: None,
                branch: None,
                chain: None,
                compare: None,
                arrow: None,
                equivalent: None,
                untestable: None,
                reads: None,
                used_in: None,
                statement_inside: false,
                is_static: false,
                unplaceable: None,
            }
        })
        .collect()
}

/// A file as it is now, and what a run would measure in it, if PHP takes it.
fn measured_as(root: &Path, file: &str) -> Option<(Vec<u8>, PhpFileObligations)> {
    let source = std::fs::read(root.join(file)).ok()?;
    let obligations = build_php_obligations(file, &source).ok();
    obligations.map(|obligations| (source, obligations))
}

/// The mutants of the PHP files in `recorded` (each file's points, as the
/// run's manifest names them), read from under `root`. A file whose points
/// are others now has changed since the run.
pub(crate) fn list_mutants(
    root: &Path,
    recorded: &BTreeMap<String, BTreeSet<String>>,
) -> ListedMutants {
    let files = recorded.keys().cloned().collect::<Vec<_>>();
    let classes = Classes::of(root, &files);
    let listed = crate::threads::parallel_map(&files, |file| {
        let (source, obligations) = measured_as(root, file)?;
        let points = obligations.manifest.points.iter();
        let points = points
            .map(|point| point.id.clone())
            .collect::<BTreeSet<_>>();
        (Some(&points) == recorded.get(file))
            .then(|| candidates(file, &source, &obligations, &classes))
    });
    let mut changed = Vec::new();
    let mut mutants = BTreeMap::new();
    files
        .into_iter()
        .zip(listed)
        .for_each(|(file, listed)| match listed {
            Some(listed) if listed.is_empty() => {}
            Some(listed) => {
                mutants.insert(file, listed);
            }
            None => changed.push(file),
        });
    ListedMutants {
        mutants: MutantsFile::listed(PHP, MUTANT_SET, mutants),
        changed,
    }
}

/// The ids of the mutants of one file, for a plan made by hand.
#[cfg(all(test, unix))]
pub(crate) fn ids_of(root: &Path, file: &str) -> Vec<String> {
    let source = std::fs::read(root.join(file)).unwrap();
    let classes = Classes::of(root, &[file.to_owned()]);
    schemata::FileMutants::of(file, &source, &classes).ids
}

/// A file with the mutants a pass runs in it.
pub(crate) struct Mutated {
    pub(crate) file: String,
    obligations: PhpFileObligations,
    code: Text,
    /// The number of each mutant by its place in the file's list.
    pub(crate) numbers: BTreeMap<usize, u32>,
    /// The file with each of those that no switch can hold.
    alone: BTreeMap<usize, Text>,
}

impl Mutated {
    /// The file as the copy in `workspace` has it.
    pub(crate) fn within(&self, workspace: &Path) -> Text {
        self.loading(workspace, &self.code)
    }

    /// The same with a mutant that no switch can hold in the file's place,
    /// if the one at `index` is one.
    pub(crate) fn alone_within(&self, index: usize, workspace: &Path) -> Option<Text> {
        Some(self.loading(workspace, self.alone.get(&index)?))
    }

    pub(crate) fn is_alone(&self, index: usize) -> bool {
        self.alone.contains_key(&index)
    }

    fn loading(&self, workspace: &Path, code: &[u8]) -> Text {
        let runtime = crate::php_project::loading(workspace, &self.file);
        self.obligations.loading(code, &runtime)
    }
}

/// The files of `wanted` with the mutants it names, each by its place in the
/// file's list and what it was called there. One that is called something
/// else now has no number. `measured` are all files whose mutants a run
/// lists.
pub(crate) fn mutated(
    root: &Path,
    measured: &[String],
    wanted: &BTreeMap<String, BTreeMap<usize, String>>,
) -> Vec<Mutated> {
    let classes = Classes::of(root, measured);
    let mut next = 1;
    let wanted = wanted.iter().map(|(file, named)| {
        let first = next;
        next += named.len() as u32;
        (file, named, first)
    });
    let wanted = wanted.collect::<Vec<_>>();
    let read = crate::threads::parallel_map(&wanted, |(file, named, first)| {
        let (source, obligations) = measured_as(root, file)?;
        let mutants = schemata::FileMutants::of(file, &source, &classes);
        let same = named
            .iter()
            .filter(|(index, id)| mutants.ids.get(**index) == Some(id));
        let same = same.map(|(index, _)| *index).collect::<Vec<_>>();
        let switched = mutants.switched(&same, *first);
        let alone = same.iter();
        let alone = alone.filter_map(|index| Some((*index, switched.alone(*index)?)));
        let alone = alone.collect::<BTreeMap<_, _>>();
        let mut numbers = switched.numbers;
        let after = *first + numbers.len() as u32;
        numbers.extend(alone.keys().copied().zip(after..));
        Some(Mutated {
            file: (*file).clone(),
            obligations,
            code: switched.code,
            numbers,
            alone,
        })
    });
    read.into_iter().flatten().collect()
}
