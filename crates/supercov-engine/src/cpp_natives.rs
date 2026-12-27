//! Which of a function's own names are numbers or pointers.
//!
//! In C++ any operator may be a function of a class, and a function may throw.
//! Of two statements in a row the second then needs a probe of its own. What
//! is only made of numbers and pointers calls nothing: after it, control is
//! always at the next statement, and one probe speaks for both.

use std::collections::BTreeMap;

use tree_sitter::Node;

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

fn source_of<'s>(node: Node, source: &'s [u8]) -> &'s str {
    std::str::from_utf8(&source[node.byte_range()]).unwrap_or_default()
}

/// Whether a type is a number's.
fn is_a_number(node: Node, source: &[u8]) -> bool {
    match node.kind() {
        // `unsigned my_type` is a mistake, or a macro's.
        "sized_type_specifier" => {
            let named = node.child_by_field_name("type");
            named.is_none_or(|named| named.kind() == "primitive_type")
        }
        "primitive_type" => source_of(node, source) != "void",
        "qualified_identifier" => {
            let scope = node.child_by_field_name("scope");
            let name = node.child_by_field_name("name");
            scope.is_some_and(|scope| source_of(scope, source) == "std")
                && name.is_some_and(|name| {
                    let name = source_of(name, source);
                    name.ends_with("_t") && (name.contains("int") || name.contains("size"))
                        || name == "ptrdiff_t"
                        || NUMBERS.contains(&name)
                })
        }
        _ => false,
    }
}

impl<'s> Natives<'s> {
    pub(crate) fn of(function: Node, source: &'s [u8]) -> Self {
        let mut natives = Self::default();
        let mut left = vec![function];
        while let Some(node) = left.pop() {
            let mut cursor = node.walk();
            if node.kind() != "function_definition"
                && let Some(of) = node.child_by_field_name("type")
            {
                let number = is_a_number(of, source);
                for declarator in node.children_by_field_name("declarator", &mut cursor) {
                    natives.declare(declarator, number, source);
                }
            }
            left.extend(children(node));
        }
        natives
    }

    fn declare(&mut self, mut declarator: Node, number: bool, source: &'s [u8]) {
        let mut depth = 0;
        let native = loop {
            let inner = declarator.child_by_field_name("declarator");
            let inner = inner.or_else(|| {
                let children = children(declarator).into_iter();
                let mut children = children.filter(Node::is_named);
                children.find(|child| child.kind() != "type_qualifier")
            });
            match declarator.kind() {
                "identifier" | "field_identifier" => {
                    break match (number, depth) {
                        (true, 0) => Some(Native::Number),
                        (true, 1) => Some(Native::Numbers),
                        (false, 0) => None,
                        _ => Some(Native::Pointer),
                    };
                }
                "pointer_declarator" | "array_declarator" => depth += 1,
                "init_declarator" | "reference_declarator" | "parenthesized_declarator" => {}
                // Functions, and what a structure is taken apart into.
                _ => {
                    let mut left = vec![declarator];
                    while let Some(node) = left.pop() {
                        if node.kind() == "identifier" {
                            self.0.insert(source_of(node, source), None);
                        }
                        left.extend(children(node));
                    }
                    return;
                }
            }
            let Some(inner) = inner else {
                return;
            };
            declarator = inner;
        };
        let name = source_of(declarator, source);
        let known = self.0.entry(name).or_insert(native);
        if *known != native {
            *known = None;
        }
    }

    /// What an expression is, if nothing in it can be a function.
    pub(crate) fn read(&self, node: Node, source: &[u8]) -> Option<Native> {
        use Native::{Number, Numbers, Pointer};
        let field = |name: &str| {
            let node = node.child_by_field_name(name)?;
            self.read(node, source)
        };
        let all = || {
            let named = children(node).into_iter().filter(Node::is_named);
            let mut named = named.filter(|node| node.kind() != "comment");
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
                    if matches!(
                        source_of(node.child_by_field_name("operator")?, source),
                        "+" | "-"
                    ) =>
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
                let operator = node.child_by_field_name("operator")?;
                match (source_of(operator, source), field("argument")?) {
                    ("*", Numbers) => Some(Number),
                    ("&", Number) => Some(Numbers),
                    ("&", _) => Some(Pointer),
                    _ => None,
                }
            }
            "subscript_expression" => {
                let index = node.child_by_field_name("indices");
                let index = index.or_else(|| node.child_by_field_name("index"))?;
                let mut within = children(index).into_iter().filter(Node::is_named);
                let read = |node| self.read(node, source);
                let known = if index.kind() == "subscript_argument_list" {
                    within.all(|node| read(node).is_some())
                } else {
                    read(index).is_some()
                };
                (known && field("argument")? == Numbers).then_some(Number)
            }
            "cast_expression" => {
                field("value")?;
                self.cast(node.child_by_field_name("type")?, source)
            }
            "call_expression" => {
                let function = node.child_by_field_name("function")?;
                let given = node.child_by_field_name("arguments")?;
                let given = children(given).into_iter().filter(Node::is_named);
                for given in given {
                    self.read(given, source)?;
                }
                match function.kind() {
                    "primitive_type" => Some(Number),
                    "template_function" => {
                        let name = function.child_by_field_name("name")?;
                        let name = source_of(name, source);
                        if !matches!(name, "static_cast" | "reinterpret_cast" | "const_cast") {
                            return None;
                        }
                        let of = function.child_by_field_name("arguments")?;
                        let of = children(of).into_iter().find(Node::is_named)?;
                        self.cast(of, source)
                    }
                    _ => is_a_number(function, source).then_some(Number),
                }
            }
            "sizeof_expression" | "alignof_expression" => Some(Number),
            _ => None,
        }
    }

    /// What a cast to a type makes.
    fn cast(&self, of: Node, source: &[u8]) -> Option<Native> {
        let number = is_a_number(of.child_by_field_name("type")?, source);
        match of.child_by_field_name("declarator") {
            None => number.then_some(Native::Number),
            Some(declarator) if declarator.kind() == "abstract_pointer_declarator" => {
                let deeper = declarator.child_by_field_name("declarator").is_some();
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
        let mut cursor = node.walk();
        node.kind() == "declaration"
            && node
                .children_by_field_name("declarator", &mut cursor)
                .all(|declarator| {
                    let value = declarator.child_by_field_name("value");
                    let mut name = declarator;
                    while let Some(inner) = name.child_by_field_name("declarator") {
                        name = inner;
                    }
                    if name.kind() == "reference_declarator" {
                        return false;
                    }
                    let known = self.0.get(source_of(name, source));
                    known.is_some_and(Option::is_some)
                        && value.is_none_or(|value| self.read(value, source).is_some())
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_arithmetic_of_numbers_and_pointers_is_native() {
        let source = r"void f(unsigned long a, const char *p, T t, T *q, std::uint32_t w) {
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
        for node in children(function.child_by_field_name("body").unwrap()) {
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
        assert_eq!(asked, 20);
    }
}
