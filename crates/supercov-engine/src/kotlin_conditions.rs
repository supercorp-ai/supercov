//! What stands around a Kotlin condition in the copy: a call of a helper in
//! `SupercovConditions.kt`, whose contract tells the compiler what the
//! condition as written tells it (`if (name == "main") name.length`, where
//! `name` may be null).
//!
//! Kotlin 2 takes all of it from the contract. Kotlin before it takes that a
//! value is of a type or not null, but not what an equality says, so there
//! the call also names what the equality leaves not null ([`not_null`]).

use std::collections::BTreeMap;

use tree_sitter::Node;

pub const BRANCH: &str = "com.supercorp.supercov.supercovBranch";
pub const DECISION: &str = "com.supercorp.supercov.supercovDecision";
pub const CONDITION: &str = "com.supercorp.supercov.supercovCondition";
pub const NEGATE: &str = "com.supercorp.supercov.supercovNegate";
pub const REACHED: &str = "com.supercorp.supercov.supercovReached";

/// What every call of the helpers contains, and no project's own code does.
pub const CALLED: &str = "com.supercorp.supercov.supercov";

/// What a condition leaves not null, and with which outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotNull {
    /// What reads it, as the source writes it.
    pub path: String,
    pub when: bool,
    /// Whether it is a safe cast: what that casts is of its type then, which
    /// Kotlin before 2 takes from no contract.
    pub cast: bool,
}

impl NotNull {
    /// The helper's two arguments before the condition: what is not null when
    /// it holds, and when it does not. A string stands where there is nothing
    /// to say, since it never is null.
    pub fn arguments(&self) -> String {
        if self.when {
            format!("{}, \"\", ", self.path)
        } else {
            format!("\"\", {}, ", self.path)
        }
    }
}

/// The names a file declares, for reading one again beside a condition.
#[derive(Debug, Default)]
pub struct Names(BTreeMap<String, Name>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Name {
    /// Reading it runs no code: a parameter or a variable, not a property
    /// with a getter or a delegate. One of its declarations that does is
    /// reason enough not to read the name again.
    stored: bool,
    /// Its type says `?`, or is not written.
    nullable: bool,
    /// The names it was made from, which are not null where it is not:
    /// `text` of `val size = text?.length`.
    from: Vec<String>,
}

impl Names {
    pub fn of(root: Node, source: &str) -> Self {
        let mut names = Names::default();
        names.read(root, source);
        names
    }

    fn read(&mut self, node: Node, source: &str) {
        if matches!(
            node.kind(),
            "parameter" | "class_parameter" | "variable_declaration"
        ) {
            self.declare(node, source);
        }
        code(node)
            .into_iter()
            .filter(Node::is_named)
            .for_each(|child| self.read(child, source));
    }

    fn declare(&mut self, declaration: Node, source: &str) {
        let parts = code(declaration);
        let at = parts
            .iter()
            .position(|part| part.kind() == "identifier")
            .expect("the grammar gives a declaration its name");
        let written = parts[at..]
            .iter()
            .find(|part| part.kind().ends_with("_type"));
        let around = declaration
            .parent()
            .map(code)
            .expect("a declaration is in what declares it");
        let declared = Name {
            stored: !around
                .iter()
                .any(|part| matches!(part.kind(), "getter" | "property_delegate")),
            nullable: written.is_none_or(|written| written.kind() == "nullable_type"),
            from: around
                .iter()
                .rfind(|part| part.is_named() && part.start_byte() >= declaration.end_byte())
                .and_then(|value| path_of(receiver(*value), source))
                .map(|path| path.name.to_owned())
                .into_iter()
                .collect(),
        };
        self.0
            .entry(source[parts[at].byte_range()].to_owned())
            .and_modify(|known| {
                known.stored &= declared.stored;
                known.nullable |= declared.nullable;
                known.from.extend(declared.from.iter().cloned());
            })
            .or_insert(declared);
    }

    fn get(&self, name: &str) -> Option<&Name> {
        // A lambda's own parameter is declared nowhere.
        static IT: Name = Name {
            stored: true,
            nullable: true,
            from: Vec::new(),
        };
        self.0.get(name).or((name == "it").then_some(&IT))
    }
}

/// What an equality leaves not null, where the code after it names it again:
/// `x` of `x == "a"`, `x?.length == 3` and `!(x != E.A)`, and `x as? String`
/// of `(x as? String)?.length == 3`, which leaves `x` a `String`. Nothing for
/// any other condition, whose contract alone says as much.
pub fn not_null(condition: Node, source: &str, names: &Names) -> Option<NotNull> {
    let mut node = condition;
    let mut when = true;
    loop {
        match node.kind() {
            "parenthesized_expression" => node = first(node),
            "unary_expression" if starts_with(node, "!") => {
                when = !when;
                node = first(node);
            }
            "binary_expression" => break,
            _ => return None,
        }
    }
    let part = |field| {
        node.child_by_field_name(field)
            .expect("the grammar gives a binary expression its operator and operands")
    };
    match &source[part("operator").byte_range()] {
        "==" | "===" => {}
        "!=" | "!==" => when = !when,
        _ => return None,
    }
    let read = match (part("left"), part("right")) {
        (read, constant) | (constant, read) if never_null(constant, source) => read,
        _ => return None,
    };
    let path = path_of(receiver(read), source)?;
    let name = names.get(path.name)?;
    let named = std::iter::once(path.name)
        .chain(name.from.iter().map(String::as_str))
        .any(|name| named_after(condition, name, source));
    (name.stored && (name.nullable || path.cast) && named).then(|| NotNull {
        path: path.text.to_owned(),
        when,
        cast: path.cast,
    })
}

/// A node's children less the comments among them.
fn code(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| !child.is_extra())
        .collect()
}

fn starts_with(node: Node, token: &str) -> bool {
    node.child(0).is_some_and(|first| first.kind() == token)
}

/// The expression a node starts with, or stands around.
fn first(node: Node) -> Node {
    code(node)
        .into_iter()
        .find(Node::is_named)
        .expect("the grammar gives such an expression another")
}

/// Whether an expression has a value that never is null: a literal, a class,
/// or a constant or an enum's entry by its name (`Kind.LONG`, `MAX`).
fn never_null(node: Node, source: &str) -> bool {
    match node.kind() {
        "string_literal"
        | "multiline_string_literal"
        | "multi_dollar_string_literal"
        | "character_literal"
        | "number_literal"
        | "float_literal" => true,
        "parenthesized_expression" => never_null(first(node), source),
        "unary_expression" => starts_with(node, "-") && never_null(first(node), source),
        "identifier" => {
            let name = &source[node.byte_range()];
            matches!(name, "true" | "false") || name.starts_with(char::is_uppercase)
        }
        "navigation_expression" => {
            let parts = code(node);
            let has = |token: &str| parts.iter().any(|part| part.kind() == token);
            has("::")
                || !has("?.")
                    && parts
                        .iter()
                        .filter(|part| part.is_named())
                        .all(|part| never_null(*part, source))
        }
        _ => false,
    }
}

/// What the first `?.` of a chain is called on, which is not null where the
/// chain has a value; the expression itself where it has none.
fn receiver(node: Node) -> Node {
    let mut found = node;
    let mut current = node;
    while matches!(
        current.kind(),
        "navigation_expression" | "call_expression" | "index_expression"
    ) {
        let on = first(current);
        if code(current).iter().any(|part| part.kind() == "?.") {
            found = on;
        }
        current = on;
    }
    found
}

/// An expression that reads a name and runs no code.
struct Path<'s> {
    /// As the source writes it: `name`, `this.name`, `(name as? String)`.
    text: &'s str,
    name: &'s str,
    /// Whether it is a safe cast, which says of what type the name is.
    cast: bool,
}

fn path_of<'s>(node: Node, source: &'s str) -> Option<Path<'s>> {
    let text = &source[node.byte_range()];
    let path = |name| Path {
        text,
        name,
        cast: false,
    };
    match node.kind() {
        "identifier" => Some(path(text)),
        "navigation_expression" => (node.named_child_count() == 2)
            .then(|| text.strip_prefix("this."))
            .flatten()
            .map(path),
        "parenthesized_expression" => {
            path_of(first(node), source).map(|inside| Path { text, ..inside })
        }
        "as_expression" => path_of(first(node), source)
            .filter(|_| code(node).iter().any(|part| part.kind() == "as?"))
            .map(|on| Path {
                text,
                name: on.name,
                cast: true,
            }),
        _ => None,
    }
}

/// Whether the function that `node` is in names `name` after it; the file, for
/// a node in none.
fn named_after(node: Node, name: &str, source: &str) -> bool {
    let around = std::iter::successors(node.parent(), Node::parent)
        .find(|parent| {
            matches!(
                parent.kind(),
                "function_declaration"
                    | "anonymous_initializer"
                    | "secondary_constructor"
                    | "getter"
                    | "setter"
                    | "source_file"
            )
        })
        .expect("a file is around every condition");
    names_after(around, node.end_byte(), name, source)
}

fn names_after(node: Node, from: usize, name: &str, source: &str) -> bool {
    if node.end_byte() <= from {
        return false;
    }
    if node.kind() == "identifier" {
        return node.start_byte() >= from && &source[node.byte_range()] == name;
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| names_after(child, from, name, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jvm_instrumenter::{JvmLanguage, parse};

    /// What the condition of the first `if` of `source` leaves not null.
    fn known(source: &str) -> Option<NotNull> {
        fn condition(node: Node) -> Option<Node> {
            if node.kind() == "if_expression" {
                return node.child_by_field_name("condition");
            }
            code(node).into_iter().find_map(condition)
        }
        let tree = parse(source, JvmLanguage::Kotlin).unwrap_or_else(|error| panic!("{error}"));
        let root = tree.root_node();
        not_null(
            condition(root).expect("an if"),
            source,
            &Names::of(root, source),
        )
    }

    /// What [`known`] says of `if (<condition>) <after>` in a function of
    /// `parameters`: what is not null, `!` before it where that is when the
    /// condition fails.
    fn says(parameters: &str, condition: &str, after: &str) -> String {
        let source = format!("fun f({parameters}) {{ if ({condition}) g()\n    {after} }}\n");
        known(&source).map_or(String::new(), |known| {
            assert_eq!(known.cast, known.path.contains("as?"), "{source}");
            format!("{}{}", if known.when { "" } else { "!" }, known.path)
        })
    }

    /// An equality with what never is null leaves the other side not null,
    /// and so what a safe call reads: with the outcome that says they are
    /// equal.
    #[test]
    fn an_equality_says_what_is_not_null() {
        for (condition, expected) in [
            ("x == \"a\"", "x"),
            ("\"a\" == x", "x"),
            ("x === E.A", "x"),
            ("x != \"a\"", "!x"),
            ("x !== \"a\"", "!x"),
            ("!(x == \"a\")", "!x"),
            ("(!(x != \"a\"))", "x"),
            ("x?.length == 3", "x"),
            ("x?.trim()?.length == 3", "x"),
            ("x?.get(0) == 'a'", "x"),
            ("x?.y[0] == 1", "x"),
            ("x /* why */ == \"a\"", "x"),
            ("(x as? String)?.length == 3", "(x as? String)"),
            ("(x as? String) == \"a\"", "(x as? String)"),
            // What is no equality, or is one with what may be null.
            ("x < \"a\"", ""),
            ("x == y", ""),
            ("x", ""),
            ("-x == 1", ""),
            ("f(x) == 1", ""),
            ("(x as String).length == 1", ""),
            ("(f() as? String) == \"a\"", ""),
            // A name the file does not declare.
            ("other == \"a\"", ""),
        ] {
            assert_eq!(says("x: Any?", condition, "h(x)"), expected, "{condition}");
        }
    }

    /// Literals, classes and constants never are null; a name written small
    /// may be, and what a safe call gives.
    #[test]
    fn what_never_is_null() {
        for (value, never) in [
            ("\"\"\"a\"\"\"", true),
            ("$$\"a\"", true),
            ("1.5", true),
            ("(-1)", true),
            ("true", true),
            ("false", true),
            ("MAX", true),
            ("Kind.LONG", true),
            ("String::class", true),
            ("null", false),
            ("Kind.long", false),
            ("Kind?.LONG", false),
            ("!B", false),
            ("+1", false),
            ("-n", false),
            ("g()", false),
        ] {
            let expected = if never { "x" } else { "" };
            assert_eq!(
                says("x: Any?", &format!("x == {value}"), "h(x)"),
                expected,
                "{value}"
            );
        }
    }

    /// Only a name that may be null, that reading again runs no code, and
    /// that the function names after the condition is worth passing.
    #[test]
    fn a_name_is_passed_where_the_code_after_needs_it() {
        assert_eq!(says("x: String?", "x == \"a\"", "h(x)"), "x");
        assert_eq!(says("x: String", "x == \"a\"", "h(x)"), "");
        assert_eq!(says("x: String?", "x == \"a\"", "h()"), "");
        // Named before the condition alone.
        assert_eq!(
            known("fun f(x: String?) { h(x); if (x == \"a\") g() }\n"),
            None
        );
        // In another function.
        assert_eq!(
            known("fun f(x: String?) { if (x == \"a\") g() }\nfun h(x: String?) = x\n"),
            None
        );
        // A cast says of what type a name is that never was null.
        assert_eq!(says("x: Any", "(x as? E) == E.A", "h(x)"), "(x as? E)");
        // Its type is not written: it may be null.
        assert_eq!(says("", "it == 1", "h(it)"), "it");
        assert!(known("fun f() { val x = g(); if (x == 1) h(x) }\n").is_some());
        // What a value was made from is not null where it is not.
        let made = "fun f(x: String?) { val n = x?.length; if (n == 2) h(x) }\n";
        assert_eq!(known(made).unwrap().path, "n");
    }

    /// A property is read again where that runs no code of its own, however
    /// often its name is declared, and in whatever body the condition is.
    #[test]
    fn a_property_is_read_again_only_where_it_is_stored() {
        let class = |property: &str, condition: &str| {
            known(&format!(
                "class C(val kind: String?) {{\n    {property}\n    init {{ if ({condition}) g(kind, size, lazied, computed) }}\n}}\n"
            ))
            .map(|known| known.path)
        };
        let stored = Some("kind".to_owned());
        assert_eq!(class("", "kind == \"a\""), stored);
        assert_eq!(class("", "this.kind == \"a\""), Some("this.kind".into()));
        assert_eq!(class("", "this.kind.size == 1"), None);
        assert_eq!(
            class("val size: Int? = null", "size == 1"),
            Some("size".into())
        );
        assert_eq!(class("val lazied by lazy { 1 }", "lazied == 1"), None);
        assert_eq!(
            class("val computed: Int? get() = g()", "computed == 1"),
            None
        );
        // Declared twice: read again only where both are stored, and passed
        // where one may be null.
        assert_eq!(class("fun h(kind: String) {}", "kind == \"a\""), stored);
        assert_eq!(class("val kind: Int? get() = 1", "kind == 1"), None);
        // In a getter, a setter, a constructor and a file's own property: the
        // name counts where it follows in the same body.
        for (source, passed) in [
            (
                "class C(val a: Int?) {\n    val b: Int get() { if (a == 1) h(a); return 1 }\n}\n",
                true,
            ),
            (
                "class C(val a: Int?) {\n    val b: Int get() { if (a == 1) h(); return 1 }\n    val c = a\n}\n",
                false,
            ),
            (
                "var a: Int? = 1\n    get() { if (a == 1) h(a); return 1 }\n",
                false,
            ),
            ("var a: Int? = 1\n    set(v) { if (a == 1) h(a) }\n", true),
            (
                "class C(val a: Int?) {\n    constructor(b: Int?, c: Int) : this(b) { if (b == 1) h(b) }\n}\n",
                true,
            ),
            ("val a: Int? = 1\nval b = if (a == 1) h(a) else 0\n", true),
        ] {
            assert_eq!(known(source).is_some(), passed, "{source}");
        }
    }

    /// Before the condition go what is not null when it holds, and when it
    /// fails, a string where one has nothing to say.
    #[test]
    fn the_arguments_come_before_the_condition() {
        let known = |when| NotNull {
            path: "x".into(),
            when,
            cast: false,
        };
        assert_eq!(known(true).arguments(), "x, \"\", ");
        assert_eq!(known(false).arguments(), "\"\", x, ");
    }
}
