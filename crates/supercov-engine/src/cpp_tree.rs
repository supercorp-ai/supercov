//! The parts of a node of C's or C++'s tree, by their names.
//!
//! The library looks a name up among all of the grammar's, as text, each time
//! it is asked for one. A plan asks some hundred thousand times.

use std::sync::LazyLock;

use tree_sitter::{Language, Node};

/// Those that are asked for.
const NAMES: [&str; 23] = [
    "declarator",
    "type",
    "body",
    "name",
    "function",
    "arguments",
    "operator",
    "argument",
    "left",
    "right",
    "condition",
    "consequence",
    "alternative",
    "parameters",
    "initializer",
    "update",
    "value",
    "scope",
    "indices",
    "index",
    "default_value",
    "size",
    "field",
];

/// What a grammar calls each of `NAMES`, if it has one.
struct Fields {
    grammar: Language,
    numbers: [Option<u16>; NAMES.len()],
}

impl Fields {
    fn of(grammar: Language) -> Self {
        let number = |name| grammar.field_id_for_name(name).map(u16::from);
        let numbers = NAMES.map(number);
        Self { grammar, numbers }
    }
}

static CPP: LazyLock<Fields> = LazyLock::new(|| Fields::of(tree_sitter_cpp::LANGUAGE.into()));
static C: LazyLock<Fields> = LazyLock::new(|| Fields::of(tree_sitter_c::LANGUAGE.into()));

/// The number of a part in the grammar that `node` is of.
pub(crate) fn number_of(node: Node, name: &str) -> Option<u16> {
    let is_cpp = *node.language() == CPP.grammar;
    let fields = if is_cpp { &*CPP } else { &*C };
    let place = NAMES.iter().position(|known| *known == name);
    fields.numbers[place.expect("every part that is asked for has its place")]
}

pub(crate) trait Parts<'t> {
    /// The part that the grammar calls `name`.
    fn part(&self, name: &str) -> Option<Node<'t>>;
}

impl<'t> Parts<'t> for Node<'t> {
    fn part(&self, name: &str) -> Option<Node<'t>> {
        self.child_by_field_id(number_of(*self, name)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name in every node of a text finds what the library finds.
    #[test]
    fn a_part_is_the_one_that_the_library_finds() {
        let text = "int f(int a, char *b) { for (int i = 0; i < a; i++) { b[i] = -a ? 1 : 2; } \
                    if (a) return g(b); else return (int)a; }";
        for grammar in [tree_sitter_c::LANGUAGE, tree_sitter_cpp::LANGUAGE] {
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(&grammar.into()).unwrap();
            let tree = parser.parse(text, None).unwrap();
            let (mut left, mut found) = (vec![tree.root_node()], 0);
            while let Some(node) = left.pop() {
                for name in NAMES {
                    assert_eq!(node.part(name), node.child_by_field_name(name), "{name}");
                    found += usize::from(node.part(name).is_some());
                }
                left.extend(node.children(&mut node.walk()));
            }
            assert!(found > 30, "{found}");
        }
    }
}
