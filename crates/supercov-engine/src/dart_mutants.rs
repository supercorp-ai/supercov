//! Dart's mutants: finding them, and writing all of a file's into one source.
//!
//! The rules are those of `package:mutant`, read without the types a Dart
//! analyzer would give: a change the compiler refuses is `unviable`. Every
//! mutant is in the source beside what it changes, and an integer says which
//! one is on, so the tests are compiled once. A change that the compiler
//! refuses only there, as where it no longer proves that a variable is set,
//! moves to a copy of the whole function body and is then read by itself; one
//! where the language demands a constant gets a build of its own.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::rc::Rc;

use tree_sitter::Node;

use crate::dart_instrumenter::{
    build_dart_obligations, child, children, connective, field, import_place, negated, parse,
    part_of, range, unparenthesized, within,
};
use crate::mutant_list::{CandidateMutant, ListedMutants, MutantOperator, MutantsFile};
use crate::source_manifest::names_word;

/// Dart's name in a mutant list.
pub const DART: &str = "dart";

/// The rules' name and version.
pub const MUTANT_SET: &str = "supercov-dart@1";

type Range = (usize, usize);

/// Members that only describe an object, and `main`: a change there is one
/// nobody tests.
const LEFT_ALONE: &[&str] = &[
    "toString",
    "stringify",
    "hashCode",
    "props",
    "debugFillProperties",
    "dispose",
    "noSuchMethod",
    "main",
];
/// Calls that only write a log, by what is called and by what it is called on.
const LOGS: &[&str] = &["print", "debugPrint", "debugPrintStack", "log"];
const LOGGERS: &[&str] = &["log", "logger", "_log", "_logger", "Logger"];
/// Arguments that name a thing for whoever debugs it.
const LABELS: &[&str] = &["debugLabel", "debugName", "debugOwner"];
/// What is told of the garbage collector's work, so that a test of it can
/// come out either way.
const FINALIZERS: &[&str] = &["Finalizer", "NativeFinalizer"];
const WEAK: &str = "WeakReference";

/// One change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DartMutant {
    pub mutator: &'static str,
    /// What the list calls the change.
    pub replacement: String,
    /// The changed range, and what it can become: the first that compiles.
    pub range: Range,
    pub texts: Vec<String>,
    pub operator: Option<Range>,
    /// A statement that is removed, not an expression that is replaced.
    pub statement: bool,
    /// The `const` keywords the changed copy has to lose, and the outermost
    /// expression that has one.
    pub drops: Vec<Range>,
    pub outer: Option<Range>,
    /// The function body it is in, and whether that is a block.
    pub body: Option<(Range, bool)>,
    /// Whether the language demands a constant there, though nothing around
    /// it says `const`: a default value, or what a const constructor sets.
    pub own: bool,
}

/// What is written for the runtime, at a place or around a range.
#[derive(Debug)]
struct Note {
    at: usize,
    /// Where the other end is of what is around a range.
    other: usize,
    /// Whether it comes before what else begins there.
    closes: bool,
    text: &'static str,
}

impl Note {
    fn range(&self) -> Range {
        (self.at.min(self.other), self.at.max(self.other))
    }

    /// Whether it is written with what is inside of `outer`, and not around it.
    fn inside(&self, outer: Range) -> bool {
        let (from, to) = self.range();
        if from == to {
            return outer.0 < from && to < outer.1;
        }
        outer.0 <= from && to <= outer.1 && outer != (from, to)
    }
}

/// A file's mutants, and what writing them into it needs.
#[derive(Debug, Default)]
pub(crate) struct DartFileMutants {
    pub mutants: Vec<DartMutant>,
    notes: Vec<Note>,
    import: Option<usize>,
    pub part: bool,
}

/// What a function says it returns, of what a mutant can return instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Returns {
    Unknown,
    Nothing,
    Nullable,
    Bool,
    Int,
    Double,
    Text,
}

/// What is around a node.
#[derive(Clone)]
struct Around<'s> {
    body: Option<(Range, bool)>,
    returns: Returns,
    /// The `const` keywords so far, and the outermost expression with one.
    constant: Option<(Rc<Vec<Range>>, Range)>,
    own: bool,
    /// The names of the variables of the function.
    locals: Rc<HashSet<&'s str>>,
}

struct Finder<'s> {
    source: &'s str,
    found: DartFileMutants,
    seen: HashSet<(Range, bool, String)>,
}

/// The mutants of a source, in the order they are written in.
pub(crate) fn find(source: &str) -> Result<DartFileMutants, String> {
    let tree = parse(source)?;
    let root = tree.root_node();
    let top = children(root);
    let mut finder = Finder {
        source,
        found: DartFileMutants {
            import: import_place(&top),
            part: top.iter().any(|node| node.kind() == "part_of_directive"),
            ..DartFileMutants::default()
        },
        seen: HashSet::new(),
    };
    finder.read(root);
    let mut found = finder.found;
    found
        .mutants
        .sort_by_key(|mutant| (mutant.range.0, std::cmp::Reverse(mutant.range.1)));
    // The outer ones open first, and close last.
    found
        .notes
        .sort_by_key(|note| (note.at, !note.closes, std::cmp::Reverse(note.other)));
    Ok(found)
}

/// Whether a node is a word that says where the expression after it is.
fn has_const(node: Node) -> bool {
    matches!(
        node.kind(),
        "const_object_expression"
            | "list_literal"
            | "set_or_map_literal"
            | "record_literal"
            | "static_member_shorthand"
    ) && child(node, "const").is_some()
}

fn is_text(node: Node) -> bool {
    let node = unparenthesized(node);
    node.kind() == "string_literal"
        || node.kind() == "additive_expression" && children(node).into_iter().any(is_text)
}

/// What a declared type is, `inside` a future where the function is `async`.
fn returned_by(written: &str, inside: bool) -> Returns {
    let written = written.split_whitespace().collect::<String>();
    let mut said = written.as_str();
    if said.starts_with("Future<") || said.starts_with("FutureOr<") {
        let Some(inner) = said.strip_suffix('>').filter(|_| inside) else {
            return Returns::Unknown;
        };
        said = &inner[inner.find('<').map_or(0, |at| at + 1)..];
    }
    match said {
        "void" => Returns::Nothing,
        "dynamic" | "Object?" => Returns::Unknown,
        _ if said.starts_with("Future") => Returns::Unknown,
        _ if said.ends_with('?') => Returns::Nullable,
        "bool" => Returns::Bool,
        "int" | "num" => Returns::Int,
        "double" => Returns::Double,
        "String" => Returns::Text,
        _ => Returns::Unknown,
    }
}

/// The signature of a function, out of a method's.
fn signature_of(declaration: Node) -> Option<Node> {
    let signature =
        field(declaration, "signature").or_else(|| child(declaration, "function_signature"));
    signature.map(|signature| {
        if signature.kind() == "method_signature" {
            children(signature)[0]
        } else {
            signature
        }
    })
}

/// The sign that counts the other way.
fn flipped(sign: &str) -> &'static str {
    if sign == "++" { "--" } else { "++" }
}

impl<'s> Finder<'s> {
    fn text(&self, node: Node) -> &'s str {
        &self.source[node.byte_range()]
    }

    /// Reads the file. Without recursion: a generated chain of a thousand
    /// operands is as deep a tree.
    fn read(&mut self, root: Node) {
        let around = Around {
            body: None,
            returns: Returns::Unknown,
            constant: None,
            own: false,
            locals: Rc::default(),
        };
        let mut waiting = vec![(root, around)];
        loop {
            let Some((node, around)) = waiting.pop() else {
                return;
            };
            let inside = self.node(node, &around);
            waiting.extend(inside.into_iter().rev());
        }
    }

    /// The names of a function's parameters and variables, of those inside it
    /// too.
    fn names(&self, function: Node) -> HashSet<&'s str> {
        let named = within(function, |_| true).filter(|node| {
            matches!(
                node.kind(),
                "formal_parameter"
                    | "variable_pattern"
                    | "initialized_variable_declaration"
                    | "initialized_identifier"
                    | "for_statement"
                    | "for_element"
            )
        });
        let names =
            named.filter_map(|node| field(node, "name").or_else(|| child(node, "identifier")));
        names.map(|name| self.text(name)).collect()
    }

    /// Finds what can change at a node. Returns the nodes in it to read, each
    /// with what is around it.
    fn node<'t>(&mut self, node: Node<'t>, around: &Around<'s>) -> Vec<(Node<'t>, Around<'s>)> {
        let mut around = around.clone();
        match node.kind() {
            "annotation" | "assertion" | "assert_statement" | "import_or_export"
            | "part_directive" | "part_of_directive" | "library_name" | "formal_parameter"
            | "type" | "enum_entry" => return Vec::new(),
            kind if kind.ends_with("_pattern") => return Vec::new(),
            "function_declaration"
            | "getter_declaration"
            | "setter_declaration"
            | "method_declaration"
            | "local_function_declaration" => {
                let signature = signature_of(node);
                let name = signature.and_then(|signature| field(signature, "name"));
                let inner = around.body.is_some();
                if !inner && name.is_some_and(|name| LEFT_ALONE.contains(&self.text(name))) {
                    return Vec::new();
                }
                if !inner {
                    around.locals = Rc::new(self.names(node));
                }
                let body = field(node, "body").or_else(|| child(node, "function_body"));
                let said = signature
                    .and_then(|signature| field(signature, "return_type"))
                    .map(|said| self.text(said));
                around.returns = body.zip(said).map_or(Returns::Unknown, |(body, said)| {
                    let generates = child(body, "sync*").or_else(|| child(body, "async*"));
                    match generates {
                        Some(_) => Returns::Unknown,
                        None => returned_by(said, child(body, "async").is_some()),
                    }
                });
            }
            "function_expression" => around.returns = Returns::Unknown,
            "function_body" | "function_expression_body" => {
                let inner = *children(node).last().expect("it is a block or a value");
                if inner.kind() == "native" {
                    return Vec::new();
                }
                around.own = false;
                around.constant = None;
                let block = inner.kind() == "block";
                around.body = Some((range(inner), block));
                if !block {
                    self.returned(inner, &around);
                    if around.returns == Returns::Nothing && self.removable(inner) {
                        self.replace(
                            inner,
                            "CallExpression",
                            "removed",
                            vec!["null".into()],
                            &around,
                        );
                    }
                }
                self.note_collected(inner, block);
            }
            "class_declaration"
            | "mixin_declaration"
            | "extension_declaration"
            | "extension_type_declaration"
            | "enum_declaration" => return self.members(node, &around),
            "top_level_variable_declaration"
                if field(node, "modifier").is_some_and(|word| word.kind() == "const") =>
            {
                return Vec::new();
            }
            "declaration" | "initialized_variable_declaration" => {
                if child(node, "const").is_some() {
                    return Vec::new();
                }
                if node.kind() == "declaration" {
                    around.locals = Rc::new(self.names(node));
                }
            }
            "optional_formal_parameters" => {
                // What `= const []` holds is left as it is: each such change
                // is a build of its own.
                around.own = true;
                let mut cursor = node.walk();
                let defaults = node.children_by_field_name("default_value", &mut cursor);
                return defaults
                    .filter(|value| !has_const(*value))
                    .map(|value| (value, around.clone()))
                    .collect();
            }
            "switch_statement_case" | "switch_expression_case" => {
                let sign = child(node, ":").or_else(|| child(node, "=>"));
                let sign = sign.expect("it is before what is done").end_byte();
                let guard = field(node, "guard");
                let parts = children(node).into_iter();
                return parts
                    .filter(|part| guard == Some(*part) || part.start_byte() >= sign)
                    .map(|part| (part, around.clone()))
                    .collect();
            }
            "named_argument" => {
                let label = child(node, "label").and_then(|label| child(label, "identifier"));
                if label.is_some_and(|label| LABELS.contains(&self.text(label))) {
                    return Vec::new();
                }
            }
            _ => {}
        }
        if has_const(node) {
            let keyword = child(node, "const").expect("it was just found");
            let (mut drops, outer) = around.constant.take().map_or_else(
                || (Vec::new(), range(node)),
                |(drops, outer)| (drops.to_vec(), outer),
            );
            drops.push(range(keyword));
            around.constant = Some((Rc::new(drops), outer));
        }
        self.changes(node, &around);
        children(node)
            .into_iter()
            .map(|part| (part, around.clone()))
            .collect()
    }

    /// The members of a class, each with whether its values have to be
    /// constants: an object of a class with a const constructor may be made
    /// before the program runs, with its fields.
    fn members<'t>(&self, class: Node<'t>, around: &Around<'s>) -> Vec<(Node<'t>, Around<'s>)> {
        let Some(body) = field(class, "body") else {
            return Vec::new();
        };
        let header = child(class, "const").is_some();
        // An enum's constructors are constant whether they say so or not.
        let enumerated = class.kind() == "enum_declaration";
        let constructs = |member: Node<'t>| {
            child(member, "declaration").is_some_and(|said| {
                child(said, "constant_constructor_signature").is_some()
                    || enumerated && child(said, "constructor_signature").is_some()
            })
        };
        let members = children(body)
            .into_iter()
            .filter(|member| member.kind() == "member_declaration")
            .collect::<Vec<_>>();
        let constant = header || enumerated || members.iter().any(|member| constructs(*member));
        members
            .into_iter()
            .map(|member| {
                let mut around = around.clone();
                let field = child(member, "declaration").is_some_and(|said| {
                    child(said, "static").is_none()
                        && child(said, "initialized_identifier_list").is_some()
                });
                around.own = constructs(member) || constant && field;
                (member, around)
            })
            .collect()
    }

    fn changes(&mut self, node: Node, around: &Around<'s>) {
        match node.kind() {
            "logical_and_expression" | "logical_or_expression" => {
                let (sign, other) = if connective(node) == Some(true) {
                    ("&&", "||")
                } else {
                    ("||", "&&")
                };
                let mut cursor = node.walk();
                let parts = node.children(&mut cursor).collect::<Vec<_>>();
                let at = parts.iter().position(|part| part.kind() == sign);
                let at = at.expect("it is between two sides");
                if !parts[..at].iter().any(|part| guards(*part)) {
                    self.swap(node, "LogicalOperator", range(parts[at]), &[other], around);
                }
            }
            "equality_expression" => {
                let operands = children(node);
                let local = |operand: Node| {
                    let operand = unparenthesized(operand);
                    operand.kind() == "identifier" && around.locals.contains(self.text(operand))
                };
                let (left, right) = (operands[0], operands[operands.len() - 1]);
                let null = |operand: Node| operand.kind() == "null_literal";
                if !(null(left) && local(right) || null(right) && local(left)) {
                    self.operator(node, "EqualityOperator", around);
                }
            }
            "relational_expression" => {
                self.operator(node, "EqualityOperator", around);
                self.numbers(node, around);
            }
            "bitwise_and_expression"
            | "bitwise_or_expression"
            | "bitwise_xor_expression"
            | "shift_expression" => self.numbers(node, around),
            "additive_expression" | "multiplicative_expression" if !is_text(node) => {
                self.operator(node, "ArithmeticOperator", around);
                self.numbers(node, around);
            }
            "if_null_expression" => {
                let right = children(node).last().map(|right| self.text(*right));
                let right = right.expect("it has two sides").to_owned();
                self.replace(node, "NullCoalescing", "right side", vec![right], around);
            }
            "unary_expression" => self.unary(node, around),
            "postfix_expression" => {
                let operator = part_of(node, "operator");
                let other = flipped(self.text(operator));
                let counted = &self.source[node.start_byte()..operator.start_byte()];
                let text = format!("{counted}{other}");
                self.replace(node, "UpdateOperator", other, vec![text], around);
            }
            "true" => self.replace(
                node,
                "BooleanLiteral",
                "false",
                vec!["false".into()],
                around,
            ),
            "false" => self.replace(node, "BooleanLiteral", "true", vec!["true".into()], around),
            "if_statement" | "if_element" if child(node, "case").is_none() => {
                self.negate(part_of(node, "condition"), around);
            }
            "conditional_expression" => self.negate(children(node)[0], around),
            "while_statement" | "do_statement" => {
                let condition = children(part_of(node, "condition"))[0];
                self.count(Some(condition), field(node, "body"));
                if node.kind() == "while_statement" {
                    self.negate(condition, around);
                }
            }
            "for_statement" => self.count(field(node, "condition"), field(node, "body")),
            "for_element" => self.count(field(node, "condition"), None),
            "return_statement" => {
                if let Some(value) = children(node).first() {
                    self.returned(*value, around);
                }
            }
            "expression_statement" => self.statement(node, around),
            _ => {}
        }
    }

    fn unary(&mut self, node: Node, around: &Around<'s>) {
        if let Some(operand) = negated(node) {
            let text = format!("({})", self.text(operand));
            return self.replace(node, "BooleanLiteral", "removed", vec![text], around);
        }
        let Some(operator) = field(node, "operator") else {
            return;
        };
        let operand = &self.source[operator.end_byte()..node.end_byte()];
        match self.text(operator) {
            "-" => {
                let text = format!("({operand})");
                self.replace(node, "UnaryOperator", "removed", vec![text], around);
            }
            // Of `-5` and `~5` only the first may be a slip.
            "~" => {}
            sign => {
                let other = flipped(sign);
                let text = format!("{other}{operand}");
                self.replace(node, "UpdateOperator", other, vec![text], around);
            }
        }
    }

    /// The other operator of an expression with two sides, where it has one.
    fn operator(&mut self, node: Node, mutator: &'static str, around: &Around<'s>) {
        let mut cursor = node.walk();
        // `super - b - c` is one with two operators.
        let operators = node.children_by_field_name("operator", &mut cursor);
        operators.map(range).for_each(|(start, end)| {
            let others: &[&str] = match &self.source[start..end] {
                "==" => &["!="],
                "!=" => &["=="],
                "<" => &["<="],
                "<=" => &["<"],
                ">" => &[">="],
                ">=" => &[">"],
                "+" => &["-"],
                "-" => &["+"],
                // Where a whole number is asked for, the division that gives one.
                "*" => &["/", "~/"],
                _ => &["*"],
            };
            self.swap(node, mutator, (start, end), others, around);
        });
    }

    fn swap(
        &mut self,
        node: Node,
        mutator: &'static str,
        sign: Range,
        others: &[&str],
        around: &Around<'s>,
    ) {
        let (before, after) = (
            &self.source[node.start_byte()..sign.0],
            &self.source[sign.1..node.end_byte()],
        );
        let texts = others
            .iter()
            .map(|other| format!("{before}{other}{after}"))
            .collect();
        self.add(node, mutator, others[0], texts, Some(sign), false, around);
    }

    /// The whole numbers a sum or a comparison is made with.
    fn numbers(&mut self, node: Node, around: &Around<'s>) {
        children(node).into_iter().for_each(|operand| {
            let written = self.text(operand).replace('_', "");
            let next = match operand.kind() {
                "decimal_integer_literal" => {
                    let value = written.parse::<i64>().ok();
                    let next = value.and_then(|value| value.checked_add(1));
                    next.map(|next| next.to_string())
                }
                "hex_integer_literal" => {
                    let value = i64::from_str_radix(&written[2..], 16).ok();
                    let next = value.and_then(|value| value.checked_add(1));
                    next.map(|next| format!("0x{next:x}"))
                }
                _ => None,
            };
            if let Some(next) = next {
                self.replace(operand, "NumberLiteral", &next, vec![next.clone()], around);
            }
        });
    }

    /// A condition the other way round, where nothing in it already does that.
    fn negate(&mut self, condition: Node, around: &Around<'s>) {
        let inner = unparenthesized(condition);
        let changed = matches!(
            inner.kind(),
            "relational_expression"
                | "equality_expression"
                | "logical_and_expression"
                | "logical_or_expression"
                | "true"
                | "false"
        );
        if !changed && negated(inner).is_none() && !guards(inner) {
            let text = format!("!({})", self.text(condition));
            self.replace(condition, "NegatedCondition", "negated", vec![text], around);
        }
    }

    fn returned(&mut self, value: Node, around: &Around<'s>) {
        let inner = unparenthesized(value);
        let written = self.text(inner);
        let zero = written
            .trim_matches(|character| matches!(character, '0' | '.' | '_'))
            .is_empty();
        let (name, text) = match around.returns {
            Returns::Unknown | Returns::Nothing => return,
            Returns::Nullable if inner.kind() == "null_literal" => return,
            Returns::Nullable => ("null", "null".to_owned()),
            Returns::Bool => {
                if matches!(inner.kind(), "true" | "false") || negated(inner).is_some() {
                    return;
                }
                ("negated", format!("!({})", self.text(value)))
            }
            Returns::Int if zero => ("1", "1".to_owned()),
            Returns::Int => ("0", "0".to_owned()),
            Returns::Double if zero => ("1.0", "1.0".to_owned()),
            Returns::Double => ("0.0", "0.0".to_owned()),
            Returns::Text if matches!(written, "''" | "\"\"") => return,
            Returns::Text => ("''", "''".to_owned()),
        };
        self.replace(value, "ReturnValue", name, vec![text], around);
    }

    /// A call whose value nobody asks for, or a value given to a field.
    fn statement(&mut self, node: Node, around: &Around<'s>) {
        let placed = node.parent().is_some_and(|parent| {
            matches!(
                parent.kind(),
                "block" | "switch_statement_case" | "switch_statement_default"
            )
        });
        let Some(mut value) = children(node).first().copied().filter(|_| placed) else {
            return;
        };
        if let Some(awaited) = child(value, "await_expression") {
            value = children(awaited)[0];
        }
        let mutator = if self.removable(value) {
            "CallExpression"
        } else if value.kind() == "assignment_expression" && self.lasting(value, around) {
            "RemovedAssignment"
        } else {
            return;
        };
        self.add(
            node,
            mutator,
            "removed",
            vec![String::new()],
            None,
            true,
            around,
        );
    }

    /// Whether what is assigned to is no variable of the function.
    fn lasting(&self, assignment: Node, around: &Around) -> bool {
        field(assignment, "left").is_some_and(|left| {
            field(left, "object").is_some() || !around.locals.contains(self.text(left))
        })
    }

    fn removable(&self, call: Node) -> bool {
        let Some(function) = field(call, "function").filter(|_| call.kind() == "call_expression")
        else {
            return false;
        };
        let (name, target) = match function.kind() {
            "member_expression" | "null_aware_member_expression" => {
                (field(function, "property"), field(function, "object"))
            }
            _ => (Some(function), None),
        };
        let logs = |node: Option<Node>, names: &[&str]| {
            node.is_some_and(|node| names.contains(&self.text(node)))
        };
        !logs(name, LOGS) && !logs(target, LOGGERS) && target.is_none_or(|at| at.kind() != "super")
    }

    /// Counts the turns of a loop: a mutant that makes one endless is stopped
    /// by its count, which no busy machine changes.
    fn count(&mut self, condition: Option<Node>, body: Option<Node>) {
        let literal = |node: &Node| matches!(unparenthesized(*node).kind(), "true" | "false");
        if let Some(condition) = condition.filter(|condition| !literal(condition)) {
            self.around(condition, "(_$s.t()?(", "):_$s.n)");
        } else if let Some(body) = body {
            if body.kind() == "block" {
                self.first_in(body, "_$s.t();");
            } else {
                self.around(body, "{_$s.t();", "}");
            }
        }
    }

    /// Notes what is written before and after a node.
    fn around(&mut self, node: Node, before: &'static str, after: &'static str) {
        let (from, to) = range(node);
        self.found.notes.push(Note {
            at: from,
            other: to,
            closes: false,
            text: before,
        });
        self.found.notes.push(Note {
            at: to,
            other: from,
            closes: true,
            text: after,
        });
    }

    /// Notes what a block begins with.
    fn first_in(&mut self, block: Node, text: &'static str) {
        let at = block.start_byte() + 1;
        self.found.notes.push(Note {
            at,
            other: at,
            closes: true,
            text,
        });
    }

    /// Notes where a function asks what the garbage collector did: where it
    /// does, as a function that every test runs may only do so for a few, or
    /// else at its start.
    fn note_collected(&mut self, body: Node, block: bool) {
        let text = self.text(body);
        let made = names_word(text, WEAK);
        let asks = made || text.contains(".target") && names_word(self.source, WEAK);
        let finalizes = FINALIZERS.iter().any(|name| names_word(text, name));
        if !asks && !finalizes {
            return;
        }
        match self.asked(body, made).filter(|_| !finalizes) {
            Some((asked, made)) => {
                asked
                    .into_iter()
                    .for_each(|of| self.around(of, "_$s.g(", ")"));
                made.into_iter()
                    .for_each(|statement| self.around(statement, "{_$s.w();", "}"));
            }
            None if block => self.first_in(body, "_$s.w();"),
            None => self.around(body, "(_$s.w()?(", "):_$s.n)"),
        }
    }

    /// Of what a function's own code asks for a `target`, and the statements
    /// that make weak references, if it has any. None where one is anything
    /// else.
    fn asked<'t>(&self, body: Node<'t>, makes: bool) -> Option<(Vec<Node<'t>>, Vec<Node<'t>>)> {
        let own = |node: &Node| {
            // Each of those has its own notes.
            !matches!(node.kind(), "function_body" | "function_expression_body")
        };
        let mut asked = Vec::new();
        let mut made = Vec::<Node>::new();
        let mut leaves = within(body, own).filter(|node| children(*node).is_empty());
        leaves.try_for_each(|node| {
            match self.text(node) {
                // A variable of that name, unless a pattern makes it.
                "target" if !makes && !self.source[..node.start_byte()].ends_with('.') => {}
                "target" => {
                    let of = node.parent().and_then(|member| field(member, "object"));
                    let of = of.filter(|of| *of != node)?;
                    // What a `?.` before it leaves out, it leaves out with all
                    // that follows, and a type or a library is no value.
                    let said = self.text(of);
                    let last = said.rsplit('.').next().unwrap_or(said);
                    let named = last.trim_start_matches('_').starts_with(char::is_uppercase)
                        || self.source.contains(&format!(" as {said}"));
                    if said.contains('?') || said == "super" || named {
                        return None;
                    }
                    asked.push(of);
                }
                WEAK => {
                    let mut above = std::iter::successors(Some(node), |node| node.parent())
                        .take_while(|above| *above != body);
                    let statement = above.find(|above| above.kind() == "expression_statement")?;
                    if !made.contains(&statement) {
                        made.push(statement);
                    }
                }
                _ => {}
            }
            Some(())
        })?;
        Some((asked, made))
    }

    fn replace(
        &mut self,
        node: Node,
        mutator: &'static str,
        name: &str,
        texts: Vec<String>,
        around: &Around<'s>,
    ) {
        self.add(node, mutator, name, texts, None, false, around);
    }

    #[expect(clippy::too_many_arguments, reason = "each is one thing of a change")]
    fn add(
        &mut self,
        node: Node,
        mutator: &'static str,
        name: &str,
        texts: Vec<String>,
        operator: Option<Range>,
        statement: bool,
        around: &Around<'s>,
    ) {
        if !self.seen.insert((range(node), statement, texts[0].clone())) {
            return;
        }
        // One in a build of its own can stay a constant.
        let constant = around.constant.clone().filter(|_| !around.own);
        let (drops, outer) = constant.map_or((Vec::new(), None), |(drops, outer)| {
            (drops.to_vec(), Some(outer))
        });
        self.found.mutants.push(DartMutant {
            mutator,
            replacement: name.to_owned(),
            range: range(node),
            texts,
            operator,
            statement,
            drops,
            outer,
            body: around.body,
            own: around.own,
        });
    }
}

/// Whether the compiler learns something from a condition, which the code
/// after it may need.
fn guards(condition: Node) -> bool {
    let null = |operand: &Node| operand.kind() == "null_literal";
    let mut read = within(condition, |node| node.kind() != "function_expression");
    read.any(|node| {
        node.kind() == "type_test_expression"
            || node.kind() == "equality_expression" && children(node).iter().any(null)
    })
}

/// Line and column, both from one, the column in UTF-16 code units.
fn position(source: &str, offset: usize) -> (u32, u32) {
    let before = &source[..offset];
    let line = memchr::memchr_iter(b'\n', before.as_bytes()).count() + 1;
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let column = before[start..].encode_utf16().count() + 1;
    (line as u32, column as u32)
}

/// A file's mutants as the list has them, linked to the statement and the
/// function the run recorded around each.
fn candidates(file: &str, source: &str, points: &BTreeMap<String, Range>) -> Vec<CandidateMutant> {
    let found = find(source).map_or_else(|_| Vec::new(), |found| found.mutants);
    let innermost = |kind: &str, (start, end): Range| {
        points
            .iter()
            .filter(|(id, (from, to))| id.contains(kind) && *from <= start && end <= *to)
            .min_by_key(|(_, (from, to))| to - from)
    };
    found
        .into_iter()
        .map(|mutant| {
            let (start, end) = mutant.range;
            let function = innermost(":function:", mutant.range);
            // One around the function ran as the function was made.
            let statement = innermost(":statement:", mutant.range).filter(|(_, (from, to))| {
                function.is_none_or(|(_, (first, last))| first <= from && to <= last)
            });
            CandidateMutant {
                id: String::new(),
                mutator: mutant.mutator.to_owned(),
                replacement: mutant.replacement,
                start: position(source, start),
                end: position(source, end),
                original: source[start..end].to_owned(),
                operator: mutant.operator.map(|(from, to)| MutantOperator {
                    text: source[from..to].to_owned(),
                    at: from - start,
                }),
                value_used: false,
                effects: false,
                statement: statement.map(|(id, _)| id.clone()),
                function: function.map(|(id, _)| id.clone()),
                statement_inside: function.is_some() && statement.is_some(),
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
                is_static: false,
                unplaceable: None,
                log_only: false,
            }
        })
        .map(|mutant| CandidateMutant {
            id: format!(
                "{file}:{}:{}-{}:{}:{}:{}",
                mutant.start.0,
                mutant.start.1,
                mutant.end.0,
                mutant.end.1,
                mutant.mutator,
                mutant.replacement
            ),
            ..mutant
        })
        .collect()
}

/// A run's Dart mutants, listed from its sources after the run: of each file
/// in `recorded` whose points are still those the run recorded.
pub(crate) fn list_mutants(
    root: &Path,
    recorded: &BTreeMap<String, BTreeSet<String>>,
) -> ListedMutants {
    let files = recorded.iter().collect::<Vec<_>>();
    let listed = crate::threads::parallel_map(&files, |(file, points)| {
        let source = std::fs::read_to_string(root.join(file)).ok()?;
        let obligations = build_dart_obligations(file, &source, true).ok()?;
        let same = obligations.ranges.len() == points.len()
            && points.iter().all(|id| obligations.ranges.contains_key(id));
        same.then(|| candidates(file, &source, &obligations.ranges))
    });
    let mut mutants = BTreeMap::new();
    let mut changed = Vec::new();
    let files = files.into_iter().map(|(file, _)| file.clone());
    files.zip(listed).for_each(|(file, listed)| match listed {
        Some(list) if list.is_empty() => {}
        Some(list) => {
            mutants.insert(file, list);
        }
        None => changed.push(file),
    });
    ListedMutants {
        mutants: MutantsFile::listed(DART, MUTANT_SET, mutants),
        changed,
    }
}

/// Where the switch between the original and the changed code stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// Around the changed expression or statement.
    Here,
    /// Around a copy of the whole function body, which the compiler then reads
    /// as if the source had been edited.
    Body,
    /// In no build but its own.
    Own,
    /// Nowhere: the change does not compile.
    Nowhere,
}

/// A mutant in a build: its number there, which is one of the program's, where
/// it stands, and which of its texts it has.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed<'m> {
    pub number: usize,
    pub mutant: &'m DartMutant,
    pub place: Place,
    pub text: usize,
}

impl Placed<'_> {
    fn site(&self) -> Range {
        match (self.place, self.mutant.body) {
            (Place::Body, Some((body, _))) => body,
            _ => self.mutant.outer.unwrap_or(self.mutant.range),
        }
    }
}

/// A stretch of what was written that is a mutant's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stretch {
    pub number: usize,
    pub range: Range,
    /// Whether it stands beside the original, so its line breaks move what
    /// follows.
    added: bool,
}

/// A file with its mutants in it.
#[derive(Debug, Default)]
pub(crate) struct Written {
    pub text: String,
    copies: Vec<Stretch>,
}

impl Written {
    /// Where the compiler's line and column are, the column in UTF-16 code
    /// units.
    pub fn offset(&self, line: usize, column: usize) -> usize {
        let start = self
            .text
            .split_inclusive('\n')
            .take(line.saturating_sub(1))
            .map(str::len)
            .sum::<usize>();
        let mut left = column.saturating_sub(1);
        let line = self.text[start..].chars();
        let before = line.take_while(|character| {
            let within = left > 0 && *character != '\n';
            left = left.saturating_sub(character.len_utf16());
            within
        });
        start + before.map(char::len_utf8).sum::<usize>()
    }

    /// The number of the innermost mutant whose changed code is there.
    pub fn mutant_at(&self, offset: usize) -> Option<usize> {
        self.copies
            .iter()
            .filter(|copy| copy.range.0 <= offset && offset <= copy.range.1)
            .min_by_key(|copy| copy.range.1 - copy.range.0)
            .map(|copy| copy.number)
    }

    /// The line of the source that a place outside every changed copy is from.
    pub fn source_line(&self, offset: usize) -> usize {
        let breaks =
            |(from, to): Range| memchr::memchr_iter(b'\n', &self.text.as_bytes()[from..to]).count();
        let added = self
            .copies
            .iter()
            .filter(|copy| copy.added && copy.range.1 <= offset)
            .map(|copy| breaks(copy.range))
            .sum::<usize>();
        1 + breaks((0, offset)) - added
    }
}

/// Marks around a mutant's code while a file is written. No source has them:
/// Unicode never gives them to a character.
const OPEN: char = '\u{FDD0}';
const NAMED: char = '\u{FDD1}';
const CLOSE: char = '\u{FDD2}';

struct Writer<'a> {
    source: &'a str,
    notes: &'a [Note],
    sites: Vec<Placed<'a>>,
    next: usize,
    own: Option<usize>,
}

impl Writer<'_> {
    /// What is between two places, with the notes strictly inside, or those at
    /// the two ends too for the `whole` file, and with `edits`, sorted.
    fn slice(&self, (from, to): Range, edits: &[(Range, String)], whole: bool) -> String {
        let mut written = String::with_capacity((to - from) * 2);
        let mut at = from;
        let first = self.notes.partition_point(|note| note.at < from);
        let last = self.notes.partition_point(|note| note.at <= to);
        let all = edits;
        let ours = |note: &&Note| {
            let before = all.partition_point(|((start, _), _)| *start <= note.range().0);
            let edit = before.checked_sub(1).map(|edit| all[edit].0);
            (whole || note.inside((from, to))) && !edit.is_some_and(|edit| note.inside(edit))
        };
        let mut notes = self.notes[first..last].iter().filter(ours).peekable();
        let mut edits = edits.iter().peekable();
        loop {
            let edit = edits.peek().map(|((start, _), _)| *start);
            match (notes.peek(), edit) {
                (Some(note), edit) if edit.is_none_or(|edit| note.at <= edit) => {
                    written.push_str(&self.source[at..note.at]);
                    written.push_str(note.text);
                    at = note.at;
                    notes.next();
                }
                (_, Some(_)) => {
                    // Edits never overlap: one inside another is in its text.
                    let ((start, end), text) = edits.next().expect("it was just seen");
                    written.push_str(&self.source[at..*start]);
                    written.push_str(text);
                    at = *end;
                }
                _ => break,
            }
        }
        written.push_str(&self.source[at..to]);
        written
    }

    fn changed(&self, placed: &Placed) -> String {
        let Placed { mutant, text, .. } = placed;
        let text = if mutant.statement {
            "{}".to_owned()
        } else {
            format!("({})", mutant.texts[*text])
        };
        let drops = mutant.drops.iter().map(|drop| (*drop, String::new()));
        let mut edits = drops.chain([(mutant.range, text)]).collect::<Vec<_>>();
        edits.sort();
        let changed = self.slice(placed.site(), &edits, false);
        format!("{OPEN}{}{NAMED}{changed}{CLOSE}", placed.number)
    }

    /// The mutants before `to`, each with those inside it.
    fn inside(&mut self, to: usize) -> Vec<(Range, String)> {
        let mut found = Vec::new();
        while let Some(placed) = self.sites.get(self.next).copied() {
            let site = placed.site();
            if site.0 >= to {
                break;
            }
            self.next += 1;
            let inner = self.inside(site.1);
            let original = self.slice(site, &inner, false);
            let number = placed.number;
            let text = if self.own == Some(number) {
                self.changed(&placed)
            } else {
                let on = format!("_$s.identical(_$s.m,{number})&&_$s.r()");
                match (placed.place, placed.mutant.body) {
                    (Place::Body, Some((_, true))) => {
                        format!("{{if({on}){}else{original}}}", self.changed(&placed))
                    }
                    (Place::Here, _) if placed.mutant.statement => {
                        // An empty copy, so that an error here is traced.
                        format!("if(!({on})){OPEN}{number}!{NAMED}{{{original}}}{CLOSE}")
                    }
                    _ => format!("({on}?({}):({original}))", self.changed(&placed)),
                }
            };
            found.push((site, text));
        }
        found
    }
}

/// Writes a source with each of `placed` behind a switch, and with `own`, if
/// given, in place for good. `runtime` is the runtime as a string of Dart's.
pub(crate) fn write(
    source: &str,
    found: &DartFileMutants,
    placed: &[Placed],
    own: Option<usize>,
    runtime: &str,
) -> Written {
    let mut sites = placed
        .iter()
        .filter(|placed| {
            matches!(placed.place, Place::Here | Place::Body) || own == Some(placed.number)
        })
        .copied()
        .collect::<Vec<_>>();
    sites.sort_by_key(|placed| {
        let (start, end) = placed.site();
        (start, std::cmp::Reverse(end), placed.number)
    });
    let mut writer = Writer {
        source,
        notes: &found.notes,
        sites,
        next: 0,
        own,
    };
    let mut edits = writer.inside(source.len() + 1);
    if let Some(place) = found.import.filter(|_| !found.part) {
        let import = format!("import {runtime} as _$s;");
        edits.push(((place, place), import));
        edits.sort_by_key(|(range, _)| *range);
    }
    let marked = writer.slice((0, source.len()), &edits, true);

    // Take the marks out, and keep where they were.
    let mut text = String::with_capacity(marked.len());
    let mut copies = Vec::new();
    let mut open = Vec::new();
    let mut rest = marked.as_str();
    while let Some(at) = rest.find([OPEN, CLOSE]) {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix(OPEN) {
            let (name, after) = after.split_once(NAMED).expect("each has a number");
            open.push((name, text.len()));
            rest = after;
        } else {
            let (name, start) = open.pop().expect("each was opened");
            let beside = name.strip_suffix('!');
            copies.push(Stretch {
                number: beside
                    .unwrap_or(name)
                    .parse()
                    .expect("a number was written"),
                range: (start, text.len()),
                added: beside.is_none(),
            });
            rest = &rest[CLOSE.len_utf8()..];
        }
    }
    text.push_str(rest);
    Written { text, copies }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each mutant as `mutator original > texts`, with what is special of it.
    fn mutants(source: &str) -> Vec<String> {
        let found = find(source).unwrap();
        found
            .mutants
            .iter()
            .map(|mutant| {
                let own = if mutant.own { " (own)" } else { "" };
                let drops = if mutant.drops.is_empty() {
                    ""
                } else {
                    " (const)"
                };
                format!(
                    "{} `{}` > {}{own}{drops}",
                    mutant.mutator,
                    &source[mutant.range.0..mutant.range.1],
                    if mutant.statement {
                        "removed".into()
                    } else {
                        mutant.texts.join(" or ")
                    },
                )
            })
            .collect()
    }

    fn assert_mutants(cases: &[(&str, &[&str])]) {
        for (source, expected) in cases {
            assert_eq!(&mutants(source), expected, "{source}");
        }
    }

    #[test]
    fn values_and_operators_change_by_the_rules() {
        assert_mutants(&[
            (
                "bool f(int a) { return a > b; } int get g => 1; double d() => 2.5; String s() => a;",
                &[
                    "ReturnValue `a > b` > !(a > b)",
                    "EqualityOperator `a > b` > a >= b",
                    "ReturnValue `1` > 0",
                    "ReturnValue `2.5` > 0.0",
                    "ReturnValue `a` > ''",
                ],
            ),
            (
                "f() => [a + b, 'a' + b, -a, !a, a ?? b, a && b, true];",
                &[
                    "ArithmeticOperator `a + b` > a - b",
                    "UnaryOperator `-a` > (a)",
                    "BooleanLiteral `!a` > (a)",
                    "NullCoalescing `a ?? b` > b",
                    "LogicalOperator `a && b` > a || b",
                    "BooleanLiteral `true` > false",
                ],
            ),
            (
                "f() => [a & 0x7F, 1 << b, a ^ b, 0xFFFFFFFFFFFFFFFF | a];",
                &["NumberLiteral `0x7F` > 0x80", "NumberLiteral `1` > 2"],
            ),
            (
                "Future<bool?> f(a) async { return a > b; } Stream<int> g() async* { return 1; }",
                &[
                    "ReturnValue `a > b` > null",
                    "EqualityOperator `a > b` > a >= b",
                ],
            ),
        ]);
    }

    #[test]
    fn statements_are_removed_and_conditions_turned_around() {
        assert_mutants(&[
            (
                "void m() { this.x = 2; i++; for (var i = 0; i < 3; i++) t(); while (c) d(); final r = c ? 1 : 2; }",
                &[
                    "RemovedAssignment `this.x = 2;` > removed",
                    "UpdateOperator `i++` > i--",
                    "EqualityOperator `i < 3` > i <= 3",
                    "NumberLiteral `3` > 4",
                    "UpdateOperator `i++` > i--",
                    "NegatedCondition `c` > !(c)",
                    "NegatedCondition `c` > !(c)",
                ],
            ),
            (
                "f() { switch (a) { case 1: print(1); case > 1 when b: c(); default: d(); } }",
                &[
                    "CallExpression `c();` > removed",
                    "CallExpression `d();` > removed",
                ],
            ),
        ]);
    }

    /// What nobody would write a test for, and what the language wants to be
    /// constant: the first has no mutant, the second a build of its own.
    #[test]
    fn constants_and_what_nobody_tests() {
        assert_mutants(&[
            (
                "class A { static const int k = 1 + 1; String toString() => 'A'; int get hashCode => 1 + 2; void dispose() { a(); } }",
                &[],
            ),
            (
                "enum E { a(1 + 1); const E(this.v); final int v; } const k = 1 + 1; f() { assert(a > 1, 'x'); print(1); log('a'); }",
                &[],
            ),
            (
                "enum E { a(1); E(this.v) : w = v * 2; final int v, w; }",
                &[
                    "ArithmeticOperator `v * 2` > v / 2 or v ~/ 2 (own)",
                    "NumberLiteral `2` > 3 (own)",
                ],
            ),
            (
                "class A { final int y = 3 * 2; const A(); } f({int b = 1 + 2, c = const [1]}) {}",
                &[
                    "ArithmeticOperator `3 * 2` > 3 / 2 or 3 ~/ 2 (own)",
                    "NumberLiteral `3` > 4 (own)",
                    "NumberLiteral `2` > 3 (own)",
                    "ArithmeticOperator `1 + 2` > 1 - 2 (own)",
                    "NumberLiteral `1` > 2 (own)",
                    "NumberLiteral `2` > 3 (own)",
                ],
            ),
            (
                "f() => const Foo(a: true, debugLabel: 'x');",
                &["BooleanLiteral `true` > false (const)"],
            ),
        ]);
    }

    /// What a function gives back: only what its type lets a test see.
    #[test]
    fn a_function_returns_something_else_of_its_type() {
        assert_mutants(&[
            (
                "Future<int> f() => a; Future<int> g() async => a; FutureOr<bool> h() async => a; Future<int>? i() async => a; Future j() async => a; dynamic k() => a; Object? l() => a; List m() => a;",
                &["ReturnValue `a` > 0", "ReturnValue `a` > !(a)"],
            ),
            (
                "int f() => 0; double g() => 0.0; int? h() => null; String i() => ''; bool j() => !a; bool k() => true;",
                &[
                    "ReturnValue `0` > 1",
                    "ReturnValue `0.0` > 1.0",
                    "BooleanLiteral `!a` > (a)",
                    "BooleanLiteral `true` > false",
                ],
            ),
            (
                "void f() => a(); void g() => a; void h() => print(1); void i() { return; }",
                &["CallExpression `a()` > null"],
            ),
            ("bool f() native 'x'; bool g() native;", &[]),
        ]);
        assert!(find("f( {").is_err());
    }

    /// A change that would only undo what the compiler has learnt, as that a
    /// variable is not null, is left out.
    #[test]
    fn conditions_that_teach_the_compiler_something_stay() {
        assert_mutants(&[
            (
                "f(a) { if (a == null) b(); if (null != a) b(); if ((a) == null) b(); }",
                &[],
            ),
            (
                "f(a) { if (c == null) x(); if (null == c) x(); if (a.d != null) x(); }",
                &[
                    "EqualityOperator `c == null` > c != null",
                    "EqualityOperator `null == c` > null != c",
                    "EqualityOperator `a.d != null` > a.d == null",
                ],
            ),
        ]);
        assert_mutants(&[(
            "f(a) => [a is B && b, a != null || b, g((d) => d is B) && b, a is B ? 1 : 2, !a ? 1 : 2, !(a == 1) && b];",
            &[
                "LogicalOperator `g((d) => d is B) && b` > g((d) => d is B) || b",
                "BooleanLiteral `!a` > (a)",
                "LogicalOperator `!(a == 1) && b` > !(a == 1) || b",
                "BooleanLiteral `!(a == 1)` > ((a == 1))",
                "EqualityOperator `a == 1` > a != 1",
            ],
        )]);
        assert_mutants(&[(
            "f(a) { if (a case 1) b(); return [if (a case 1) 2, if (c) 3]; }",
            &["NegatedCondition `c` > !(c)"],
        )]);
    }

    #[test]
    fn every_operator_has_another() {
        assert_mutants(&[
            (
                "f() => [a != b, a / b, a ~/ b, a % b, ~a, ++a.b, --a.b, a.b--];",
                &[
                    "EqualityOperator `a != b` > a == b",
                    "ArithmeticOperator `a / b` > a * b",
                    "ArithmeticOperator `a ~/ b` > a * b",
                    "ArithmeticOperator `a % b` > a * b",
                    "UpdateOperator `++a.b` > --a.b",
                    "UpdateOperator `--a.b` > ++a.b",
                    "UpdateOperator `a.b--` > a.b++",
                ],
            ),
            // The largest numbers have no next one.
            (
                "f() => [a & 9223372036854775807, a & 0x7FFFFFFFFFFFFFFF, a & 1_0];",
                &["NumberLiteral `1_0` > 11"],
            ),
        ]);
    }

    #[test]
    fn what_a_statement_does_is_left_out_where_it_lasts() {
        assert_mutants(&[
            (
                "f(a) async { await b(); a = 1; c = 2; a.d = 3; super.e(); logger.f(); a?.g(); x..y(); }",
                &[
                    "CallExpression `await b();` > removed",
                    "RemovedAssignment `c = 2;` > removed",
                    "RemovedAssignment `a.d = 3;` > removed",
                    "CallExpression `a?.g();` > removed",
                ],
            ),
            (
                "f(a) { switch (a) { case 1: // why\n g(); case 2: } return switch (a) { 1 when h > 2 => i > 3, _ => 4 }; }",
                &[
                    "CallExpression `g();` > removed",
                    "EqualityOperator `h > 2` > h >= 2",
                    "NumberLiteral `2` > 3",
                    "EqualityOperator `i > 3` > i >= 3",
                    "NumberLiteral `3` > 4",
                ],
            ),
        ]);
    }

    #[test]
    fn what_is_around_a_change_decides_how_it_can_stand() {
        assert_mutants(&[
            // Names nobody tests are those of members, not of what is inside.
            (
                "f() { toString() => a > b; final (c, d) = e; }",
                &["EqualityOperator `a > b` > a >= b"],
            ),
            (
                "final a = !b; extension on num; class B; class C = D with E;",
                &["BooleanLiteral `!b` > (b)"],
            ),
            (
                "extension type const A(int a) { final b = !c; } class const F(int g) { final h = !i; }",
                &[
                    "BooleanLiteral `!c` > (c) (own)",
                    "BooleanLiteral `!i` > (i) (own)",
                ],
            ),
            (
                "f() => const A(const B(true));",
                &["BooleanLiteral `true` > false (const)"],
            ),
        ]);
    }

    /// Writes every mutant of a source where it is, but for those that
    /// `places` puts elsewhere, by their numbers.
    fn written(source: &str, places: &[(usize, Place)], own: Option<usize>) -> Written {
        let found = find(source).unwrap();
        let placed = found.mutants.iter().zip(1..).map(|(mutant, number)| {
            let place = places.iter().find(|(other, _)| *other == number);
            Placed {
                number,
                mutant,
                place: place.map_or(Place::Here, |(_, place)| *place),
                text: 0,
            }
        });
        let written = write(source, &found, &placed.collect::<Vec<_>>(), own, "'r'");
        parse(&written.text).unwrap();
        written
    }

    #[test]
    fn every_mutant_stands_behind_a_switch_of_its_own() {
        assert_eq!(
            written("int f(a) { b(); return a + 1; }", &[], None).text,
            "import 'r' as _$s;int f(a) { if(!(_$s.identical(_$s.m,1)&&_$s.r())){b();} return (_$s.identical(_$s.m,2)&&_$s.r()?((0)):((_$s.identical(_$s.m,3)&&_$s.r()?((a - 1)):(a + (_$s.identical(_$s.m,4)&&_$s.r()?((2)):(1)))))); }",
        );
        // A loop says that it turns.
        assert_eq!(
            written("f() { while (a) b(); }", &[(1, Place::Nowhere)], None).text,
            "import 'r' as _$s;f() { while ((_$s.t()?(a):_$s.n)) b(); }",
        );
        let counted = |source: &str| {
            let text = written(source, &[], None).text;
            text.strip_prefix("import 'r' as _$s;").unwrap().to_owned()
        };
        assert_eq!(
            counted("f() { for (;;) a; while (true) { b; } do c; while (false); }")
                .replace("_$s.identical(_$s.m,1)&&_$s.r()", "1")
                .replace("_$s.identical(_$s.m,2)&&_$s.r()", "2"),
            "f() { for (;;) {_$s.t();a;} while ((1?((false)):(true))) {_$s.t(); b; } do {_$s.t();c;} while ((2?((true)):(false))); }",
        );
        assert_eq!(
            counted("f() => [for (var i = 0; a; ) i, for (;;) i];"),
            "f() => [for (var i = 0; (_$s.t()?(a):_$s.n); ) i, for (;;) i];",
        );
        // So does what asks what the garbage collector did.
        for (source, noted) in [
            (
                "f() => Finalizer(a);",
                "f() => (_$s.w()?(Finalizer(a)):_$s.n);",
            ),
            (
                "WeakReference? r; f() { r.target; }",
                "WeakReference? r; f() { _$s.g(r).target; }",
            ),
            ("f() => r.target;", "f() => r.target;"),
            ("f() => useWeakReference;", "f() => useWeakReference;"),
            // Only where it does, which few tests may come to.
            (
                "WeakReference? r; get a => r != null && r!.target != null ? r!.target : target;",
                "WeakReference? r; get a => (1?((r == null)):(r != null)) && (2?((r!.target == null)):(_$s.g(r!).target != null)) ? _$s.g(r!).target : target;",
            ),
            (
                "WeakReference? r; f() { if (a) r = WeakReference(b.c()); g(() => r.target.d); }",
                "WeakReference? r; f() { if ((1?((!(a))):(a))) {_$s.w();r = WeakReference(b.c());} if(!(2)){g(() => _$s.g(r).target.d);} }",
            ),
            // At the start where that cannot be written.
            (
                "WeakReference? r; f() { r?.a.target; }",
                "WeakReference? r; f() {_$s.w(); r?.a.target; }",
            ),
            (
                "WeakReference? r; f() { Target.target; }",
                "WeakReference? r; f() {_$s.w(); Target.target; }",
            ),
            (
                "import 'a' as a; WeakReference? r; f() => a.target;",
                "import 'a' as a; WeakReference? r; f() => (_$s.w()?(a.target):_$s.n);",
            ),
            (
                "f(a) { if (a case WeakReference(:final target)) b; }",
                "f(a) {_$s.w(); if (a case WeakReference(:final target)) b; }",
            ),
            (
                "WeakReference? r; f() { super.target; }",
                "WeakReference? r; f() {_$s.w(); super.target; }",
            ),
            (
                "f() { a(WeakReference(b), WeakReference(c)); }",
                "f() { {_$s.w();if(!(1)){a(WeakReference(b), WeakReference(c));}} }",
            ),
            // And beside a mutant that begins there too.
            (
                "WeakReference? r; f() {g(() => 1); r?.a.target; }",
                "WeakReference? r; f() {_$s.w();if(!(1)){g(() => 1);} r?.a.target; }",
            ),
            (
                "f() { WeakReference? a = b; }",
                "f() {_$s.w(); WeakReference? a = b; }",
            ),
        ] {
            let written = (1..3).fold(counted(source), |text, number| {
                let on = format!("_$s.identical(_$s.m,{number})&&_$s.r()");
                text.replace(&on, &number.to_string())
            });
            assert_eq!(written, noted);
        }
        // A constant is one no more where a part of it changes.
        assert_eq!(
            written("f() => const A(b: true);", &[], None).text,
            "import 'r' as _$s;f() => (_$s.identical(_$s.m,1)&&_$s.r()?( A(b: (false))):(const A(b: true)));",
        );
    }

    #[test]
    fn a_mutant_can_have_the_function_s_body_or_a_build_to_itself() {
        let source = "f(a) { if (a == 1) b(); }";
        let body = [(1, Place::Body), (2, Place::Nowhere)];
        assert_eq!(
            written(source, &body, None).text,
            "import 'r' as _$s;f(a) {if(_$s.identical(_$s.m,1)&&_$s.r()){ if ((a != 1)) b(); }else{ if (a == 1) b(); }}",
        );
        let own = [(1, Place::Own), (2, Place::Nowhere)];
        assert_eq!(
            written(source, &own, Some(1)).text,
            "import 'r' as _$s;f(a) { if ((a != 1)) b(); }",
        );
        assert_eq!(
            written("f() { b(); }", &[(1, Place::Own)], Some(1)).text,
            "import 'r' as _$s;f() { {} }",
        );
    }

    /// What the compiler says of a place is about the mutant whose copy it is
    /// in, or about the line of the source.
    #[test]
    fn a_place_in_the_written_source_is_traced_back() {
        let written = written("f(a) {\n  return a + 1;\n}", &[(2, Place::Nowhere)], None);
        let line = written.text.lines().nth(1).unwrap();
        let changed = written.offset(2, line.find("a - 1").unwrap() + 1);
        assert_eq!(&written.text[changed..changed + 5], "a - 1");
        assert_eq!(written.mutant_at(changed), Some(1));
        let kept = written.offset(2, line.find("a + ").unwrap() + 1);
        assert_eq!(written.mutant_at(kept), None);
        assert_eq!(written.source_line(kept), 2);
        // A place past the end of a line, or of the file, is its end.
        assert_eq!(&written.text[written.offset(1, 999)..][..1], "\n");
        assert_eq!(written.offset(99, 1), written.text.len());
    }

    /// A copy of a function body has the lines of the source once more, and
    /// the mark around a statement that can be left out has none.
    #[test]
    fn lines_are_counted_without_those_of_copies() {
        let places = [(2, Place::Body)];
        let written = written("f() {\n  a();\n  return b + c;\n}\ng() {}", &places, None);
        let last = written.text.find("g()").unwrap();
        assert_eq!(written.source_line(last), 5);
        assert_eq!(written.source_line(written.text.find("else{").unwrap()), 1);
    }

    /// A mutant is linked to the function around it, and to the statement in
    /// that function: one around the function runs whether it is called or not.
    #[test]
    fn a_mutant_is_in_the_innermost_function_and_its_statement() {
        let inside = |source: &str| {
            let points = build_dart_obligations("a.dart", source, true).unwrap();
            let found = candidates("a.dart", source, &points.ranges);
            let mut found = found.iter();
            let mutant = found.find(|mutant| mutant.mutator == "BooleanLiteral");
            let mutant = mutant.unwrap();
            assert_eq!(
                mutant.statement_inside,
                mutant.statement.is_some() && mutant.function.is_some()
            );
            (mutant.function.is_some(), mutant.statement.is_some())
        };
        assert_eq!(inside("f() { x = [!a]; }"), (true, true));
        assert!(!inside("final a = !b;").0);
        assert_eq!(inside("f() { g(({b = !a}) => b); }"), (true, false));
        assert_eq!(inside("f() { ({b = !a}) => b; }"), (true, false));
    }

    #[test]
    fn a_list_names_each_mutant_and_leaves_out_files_that_changed() {
        let root = std::env::temp_dir().join(format!("supercov-dart-list-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let points = |file: &str, source: &str| {
            let obligations = build_dart_obligations(file, source, true).unwrap();
            obligations.ranges.into_keys().collect::<BTreeSet<_>>()
        };
        let source = "f() => x(!a);";
        for (file, text) in [
            ("a.dart", source),
            ("b.dart", "f() {}"),
            ("c.dart", "g() {}\nh() {}"),
            ("d.dart", "\nf() {}"),
            ("e.dart", "f( {"),
        ] {
            std::fs::write(root.join(file), text).unwrap();
        }
        assert!(list_mutants(&root, &BTreeMap::new()).changed.is_empty());
        let files = [
            "a.dart",
            "b.dart",
            "c.dart",
            "d.dart",
            "e.dart",
            "gone.dart",
        ];
        let recorded = files.map(|file| {
            let of = if file == "a.dart" { source } else { "f() {}" };
            (file.to_owned(), points(file, of))
        });
        let listed = list_mutants(&root, &BTreeMap::from(recorded));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(listed.changed, ["c.dart", "d.dart", "e.dart", "gone.dart"]);
        let mutants = &listed.mutants.files["a.dart"];
        assert_eq!(listed.mutants.files.len(), 1);
        assert_eq!(mutants[0].id, "a.dart:1:10-1:12:BooleanLiteral:removed");
    }
}
