//! Which of a function's own names are numbers or pointers.
//!
//! In C++ any operator may be a function of a class, and a function may throw.
//! Of two statements in a row the second then needs a probe of its own. What
//! is only made of numbers and pointers calls nothing: after it, control is
//! always at the next statement, and one probe speaks for both.

use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::cpp_tree::{Parts as _, number_of};

/// What the language itself does the arithmetic of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Native {
    Number,
    /// A pointer to, or an array of, numbers.
    Numbers,
    /// Any other pointer. What is behind it may be of a class.
    Pointer,
}

/// The names that a function declares as such, and nowhere as anything else.
#[derive(Debug, Default)]
pub(crate) struct Natives<'s>(BTreeMap<&'s str, Option<Native>>);

/// The standard's names for numbers that the grammar does not know.
const NUMBERS: [&str; 7] = [
    "byte",
    "int_fast32_t",
    "int_fast64_t",
    "uint_fast16_t",
    "uint_fast32_t",
    "uint_fast64_t",
    "uint_fast8_t",
];

fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// The children that are no punctuation, nor a comment.
fn named(node: Option<Node>) -> Vec<Node> {
    let children = node.map_or(Vec::new(), children).into_iter();
    let children = children.filter(|child| child.is_named() && child.kind() != "comment");
    children.collect()
}

/// What a variable is declared with, from the outside to its name.
const DECLARATORS: &[&str] = &[
    "identifier",
    "field_identifier",
    "pointer_declarator",
    "array_declarator",
    "init_declarator",
    "reference_declarator",
    "parenthesized_declarator",
];

/// A declarator and those in it, each in the one before.
fn parts_of(declarator: Node<'_>) -> Vec<Node<'_>> {
    fn inner<'t>(declarator: &Node<'t>) -> Option<Node<'t>> {
        let inner = declarator.part("declarator");
        inner.or_else(|| {
            let mut children = named(Some(*declarator)).into_iter();
            children.find(|child| child.kind() != "type_qualifier")
        })
    }
    std::iter::successors(Some(declarator), inner).collect()
}

/// The part of a node that the grammar calls `name`.
fn part<'t>(node: Option<Node<'t>>, name: &str) -> Option<Node<'t>> {
    node.and_then(|node| node.part(name))
}

/// What the author wrote there.
fn said<'s>(node: Option<Node>, source: &'s [u8]) -> &'s str {
    node.map_or("", |node| source_of(node, source))
}

fn source_of<'s>(node: Node, source: &'s [u8]) -> &'s str {
    std::str::from_utf8(&source[node.byte_range()]).unwrap_or_default()
}

/// Whether a type is a number's.
fn is_a_number(node: Node, source: &[u8]) -> bool {
    match node.kind() {
        // `unsigned my_type` is a mistake, or a macro's.
        "sized_type_specifier" => {
            let named = node.part("type");
            named.is_none_or(|named| named.kind() == "primitive_type")
        }
        "primitive_type" => source_of(node, source) != "void",
        "qualified_identifier" => {
            let name = said(node.part("name"), source);
            said(node.part("scope"), source) == "std"
                && (name.ends_with("_t") && (name.contains("int") || name.contains("size"))
                    || name == "ptrdiff_t"
                    || NUMBERS.contains(&name))
        }
        _ => false,
    }
}

impl<'s> Natives<'s> {
    pub(crate) fn of(function: Node, source: &'s [u8]) -> Self {
        let mut natives = Self::default();
        let typed = number_of(function, "type");
        let mut cursor = function.walk();
        // Each node around the one at the cursor, and whether its type was met.
        // What the function itself returns is of no name in it.
        let mut around = vec![(function, true)];
        let mut below = cursor.goto_first_child();
        while below {
            let node = cursor.node();
            if let Some((of, met @ false)) = around.last_mut()
                && cursor.field_id().map(u16::from) == typed
            {
                *met = true;
                // In whichever order they are read: a name that is not always
                // of the same kind is of none.
                if of.kind() != "function_definition" {
                    let number = is_a_number(node, source);
                    let mut within = of.walk();
                    for declarator in of.children_by_field_name("declarator", &mut within) {
                        natives.declare(declarator, number, source);
                    }
                }
            }
            if cursor.goto_first_child() {
                around.push((node, false));
                continue;
            }
            while !cursor.goto_next_sibling() {
                around.pop();
                cursor.goto_parent();
                below = !around.is_empty();
                if !below {
                    break;
                }
            }
        }
        natives
    }

    /// Takes every name in a node for one of something else.
    fn hide(&mut self, node: Node, source: &'s [u8]) {
        if node.kind() == "identifier" {
            self.0.insert(source_of(node, source), None);
        }
        let inner = children(node).into_iter();
        inner.for_each(|inner| self.hide(inner, source));
    }

    fn declare(&mut self, declarator: Node, number: bool, source: &'s [u8]) {
        let parts = parts_of(declarator);
        // Functions, and what a structure is taken apart into.
        if let Some(other) = parts
            .iter()
            .find(|part| !DECLARATORS.contains(&part.kind()))
        {
            return self.hide(*other, source);
        }
        let deeper =
            |part: &&Node| matches!(part.kind(), "pointer_declarator" | "array_declarator");
        let native = match (number, parts.iter().filter(deeper).count()) {
            (true, 0) => Some(Native::Number),
            (true, 1) => Some(Native::Numbers),
            (false, 0) => None,
            _ => Some(Native::Pointer),
        };
        let name = parts.last().map_or("", |name| source_of(*name, source));
        let known = self.0.entry(name).or_insert(native);
        if *known != native {
            *known = None;
        }
    }

    /// What an expression is, if nothing in it can be a function.
    pub(crate) fn read(&self, node: Node, source: &[u8]) -> Option<Native> {
        use Native::{Number, Numbers, Pointer};
        let field = |name: &str| {
            let node = node.part(name);
            node.and_then(|node| self.read(node, source))
        };
        let all = || {
            let mut named = named(Some(node)).into_iter();
            named.try_fold(Number, |_, node| self.read(node, source))
        };
        match node.kind() {
            "number_literal" | "char_literal" | "true" | "false" => Some(Number),
            "string_literal" | "concatenated_string" => Some(Numbers),
            "null" | "nullptr" => Some(Pointer),
            "identifier" => *self.0.get(source_of(node, source))?,
            "parenthesized_expression" | "expression_statement" | "comma_expression" => all(),
            "unary_expression" => field("argument").map(|_| Number),
            "update_expression" => field("argument"),
            "assignment_expression" => {
                field("right")?;
                field("left")
            }
            "binary_expression" => match (field("left")?, field("right")?) {
                (Number, Number) => Some(Number),
                (Number, pointer) | (pointer, Number)
                    if matches!(said(node.part("operator"), source), "+" | "-") =>
                {
                    Some(pointer)
                }
                _ => Some(Number),
            },
            "conditional_expression" => {
                field("condition")?;
                field("consequence")?;
                field("alternative")
            }
            "pointer_expression" => {
                let operator = said(node.part("operator"), source);
                match (operator, field("argument")) {
                    ("*", Some(Numbers)) => Some(Number),
                    ("&", Some(Number)) => Some(Numbers),
                    ("&", Some(_)) => Some(Pointer),
                    _ => None,
                }
            }
            "subscript_expression" => {
                // The grammar of C knows of one alone.
                let known = match node.part("indices") {
                    Some(list) => {
                        let mut within = named(Some(list)).into_iter();
                        within.all(|node| self.read(node, source).is_some())
                    }
                    None => field("index").is_some(),
                };
                (known && field("argument") == Some(Numbers)).then_some(Number)
            }
            "cast_expression" => {
                field("value")?;
                Self::cast(node.part("type"), source)
            }
            "call_expression" => {
                let mut given = named(part(Some(node), "arguments")).into_iter();
                if !given.all(|given| self.read(given, source).is_some()) {
                    return None;
                }
                let function = part(Some(node), "function");
                let casts = ["static_cast", "reinterpret_cast", "const_cast"];
                if casts.contains(&said(part(function, "name"), source)) {
                    let of = named(part(function, "arguments"));
                    return Self::cast(of.first().copied(), source);
                }
                let number = function.is_some_and(|function| is_a_number(function, source));
                number.then_some(Number)
            }
            "sizeof_expression" | "alignof_expression" => Some(Number),
            _ => None,
        }
    }

    /// What a cast to a type makes.
    fn cast(of: Option<Node>, source: &[u8]) -> Option<Native> {
        let number = part(of, "type").is_some_and(|of| is_a_number(of, source));
        match part(of, "declarator") {
            None => number.then_some(Native::Number),
            Some(declarator) if declarator.kind() == "abstract_pointer_declarator" => {
                let deeper = declarator.part("declarator").is_some();
                Some(if number && !deeper {
                    Native::Numbers
                } else {
                    Native::Pointer
                })
            }
            Some(_) => None,
        }
    }

    /// Whether a declaration makes only such, of nothing else.
    pub(crate) fn declares(&self, node: Node, source: &[u8]) -> bool {
        let number = part(Some(node), "type").is_some_and(|of| is_a_number(of, source));
        let is_native = |declarator: Node| {
            let parts = parts_of(declarator);
            let has = |kind: &str| parts.iter().any(|part| part.kind() == kind);
            // Each of an array of a class is made by its constructor.
            let made = !number && has("array_declarator") && !has("pointer_declarator");
            let name = parts.last().map_or("", |name| source_of(*name, source));
            let known = self.0.get(name).is_some_and(Option::is_some);
            let value = declarator.part("value");
            known
                && !made
                && !has("reference_declarator")
                && value.is_none_or(|value| self.read(value, source).is_some())
        };
        let mut cursor = node.walk();
        let mut declarators = node.children_by_field_name("declarator", &mut cursor);
        node.kind() == "declaration" && declarators.all(is_native)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_arithmetic_of_numbers_and_pointers_is_native() {
        let source = r"void f(unsigned long a, const char *p, T t, T *q, std::uint32_t w, long known2) {
            int i = 0, both = 1, *r = &i;
            char text[4];
            auto known = 1;
            for (T both : t) {}
            auto [x, y] = t;
            T made(a);
            yes; a = a * 3 + 1;
            yes; p++;
            yes; w = std::uint32_t(a) + static_cast<int>(*p) - (short)text[i + 1];
            yes; *r = p == nullptr ? 1 : i;
            yes; i = sizeof(T), q += 2;
            yes; int late = *p << 2;
            yes; i = -i + int() + (int)known2 - (q - q) + (p < p);
            yes; r = &i, q = (T *)r, r = (int *)q, i = i + *(2 + r), r = i + r;
            yes; q = (const T *)&q;
            yes; w = std::size_t(1) + std::ptrdiff_t(1) + std::byte(1);
            yes; i = text[1, 2];
            yes; i = i /* one */ + (/* two */ 2) + (p == 0) + (0 < p);
            yes; r = (int *)(int **)&r;
            yes; int row[2], *rows[2], (*of)[2];
            yes; const T *these[2], (*those)[2];
            no; T made_too[2];
            no; w = std::other_t(1);
            no; w = my::int_t(1);
            no; w = std::string(1);
            no; w = (void)1;
            no; w = (int &)i;
            no; w = (int)t;
            no; w = -t;
            no; w = t + 1;
            no; w = 1 + t;
            no; w = t ? 1 : 2;
            no; w = i ? t : 2;
            no; w = *q;
            no; q = &t;
            no; w = q[1];
            no; w = text[t];
            no; w = u[1];
            no; int &z = i;
            no; int v = t;
            no; class Late;
            no; *q = 1;
            no; t = 1;
            no; i = t;
            no; both = 1;
            no; known = 2;
            no; x = 1;
            no; made = 1;
            no; a = g(1);
            no; a = MACRO;
            no; a = member + 1;
            no; i = static_cast<T>(i);
            no; T other = i;
            no; i = q->a;
            no; i = bit_cast<int>(a);
        }";
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_cpp::LANGUAGE.into();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let function = tree.root_node().child(0).unwrap();
        let bytes = source.as_bytes();
        let natives = Natives::of(function, bytes);
        let mut asked = 0;
        for node in children(function.part("body").unwrap()) {
            let before = node.prev_named_sibling();
            let expected = match before.map_or("", |before| source_of(before, bytes)) {
                "yes;" => true,
                "no;" => false,
                _ => continue,
            };
            asked += 1;
            let native = natives.read(node, bytes).is_some() || natives.declares(node, bytes);
            assert_eq!(native, expected, "{}", source_of(node, bytes));
        }
        assert_eq!(asked, 49);
        let nothing = tree.root_node().descendant_for_byte_range(0, 1).unwrap();
        assert!(Natives::of(nothing, bytes).0.is_empty());
    }

    /// The grammar of C has another shape for what is taken from an array.
    #[test]
    fn an_element_of_an_array_is_a_number_in_c() {
        let source = b"void f(int *a, struct t b) { a[1]; a[b]; }";
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        let function = tree.root_node().child(0).unwrap();
        let natives = Natives::of(function, source);
        let body = named(function.part("body"));
        let read = body
            .into_iter()
            .map(|node| natives.read(node, source).is_some());
        assert_eq!(read.collect::<Vec<_>>(), [true, false]);
    }
}
