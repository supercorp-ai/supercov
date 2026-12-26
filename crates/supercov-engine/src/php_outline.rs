//! What a PHP file declares, for `crate::source_units`.
//!
//! A doc comment is a comment to PHP, and still the program can depend on
//! it: PHPUnit up to 11 finds its data providers there, Doctrine a column's
//! type, and serializers the class of a list's items, all by reflection. So
//! a doc comment's tags are part of the declaration it stands before, and
//! only its prose is left out.

use bumpalo::Bump;
use mago_syntax::ast::{Node, TriviaKind};

use crate::php_instrumenter::{parse, range};
use crate::source_units::{Item, Outline, universally_significant};

/// Tags that speak to a reader alone. Any other may be read by a program.
const PROSE: &[&str] = &[
    "api",
    "author",
    "category",
    "copyright",
    "example",
    "fixme",
    "inheritdoc",
    "license",
    "link",
    "note",
    "package",
    "see",
    "since",
    "subpackage",
    "throws",
    "todo",
    "version",
];

/// The parts of a comment that no program reads: all of it, or a doc
/// comment's lines that belong to no tag a program may look for. Its first
/// line and its last are kept with the others.
fn prose(comment: &str) -> Vec<(usize, usize)> {
    let (mut at, mut read) = (0, false);
    let lines = comment.split_inclusive('\n').map(|line| {
        let start = at + (line.len() - line.trim_start().len());
        at += line.len();
        let said = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '/' | '*'));
        if let Some(tag) = said.strip_prefix('@') {
            let end = tag.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '\\')));
            let name = tag[..end.unwrap_or(tag.len())].to_ascii_lowercase();
            read = !PROSE.contains(&name.as_str());
        }
        (start, at - usize::from(line.ends_with('\n')), read)
    });
    let lines = lines.collect::<Vec<_>>();
    if !lines.iter().any(|(_, _, read)| *read) {
        return vec![(0, comment.len())];
    }
    let last = lines.len() - 1;
    let inner = lines.into_iter().enumerate();
    inner
        .filter(|(index, (_, _, read))| (1..last).contains(index) && !read)
        .map(|(_, (start, end, _))| (start, end))
        .collect()
}

/// The outline of a file, or `None` where the parser refuses it.
pub(crate) fn outline(source: &str) -> Option<Outline> {
    let arena = Bump::new();
    let program = parse(&arena, "", source.as_bytes());
    if program.has_errors() {
        return None;
    }
    let mut comments = Vec::new();
    // The doc comments that say something to a program.
    let mut documents = Vec::new();
    for trivia in program
        .trivia
        .iter()
        .filter(|trivia| trivia.kind.is_comment())
    {
        let (start, end) = range(trivia);
        let text = &source[start..end];
        if universally_significant(text) {
            continue;
        }
        let left_out = match trivia.kind {
            TriviaKind::DocBlockComment => prose(text),
            _ => vec![(0, text.len())],
        };
        if left_out != [(0, text.len())] {
            documents.push((start, end));
        }
        comments.extend(left_out.iter().map(|(from, to)| (start + from, start + to)));
    }

    let written = |name: &[u8]| String::from_utf8_lossy(name).into_owned();
    let mut strings = Vec::new();
    let mut declarations = Vec::new();
    let mut nodes = vec![(Node::Program(program), &b""[..])];
    loop {
        let Some((node, property)) = nodes.pop() else {
            return Some(Outline {
                comments,
                strings,
                declarations,
                separator: "::",
            });
        };
        let (mut start, end) = range(&node);
        let property = match node {
            Node::HookedProperty(node) => node.item.variable().name,
            Node::FunctionLikeParameter(node) => node.variable.name,
            _ => property,
        };
        let declared = match node {
            Node::LiteralString(_) | Node::CompositeString(_) | Node::Inline(_) => {
                strings.push((start, end));
                None
            }
            Node::Function(node) => Some((written(node.name.value), "function")),
            Node::Method(node) if node.name.value.eq_ignore_ascii_case(b"__construct") => {
                Some((written(node.name.value), "constructor"))
            }
            Node::Method(node) => Some((written(node.name.value), "method")),
            Node::PropertyHook(node) => {
                let hook = written(node.name.value);
                let kind = if hook.eq_ignore_ascii_case("get") {
                    "get"
                } else {
                    "set"
                };
                Some((format!("{}::{hook}", written(property)), kind))
            }
            Node::Class(node) => Some((written(node.name.value), "class")),
            Node::AnonymousClass(_) => Some(("class@anonymous".into(), "class")),
            Node::Interface(node) => Some((written(node.name.value), "interface")),
            Node::Trait(node) => Some((written(node.name.value), "trait")),
            Node::Enum(node) => Some((written(node.name.value), "enum")),
            _ => None,
        };
        if let Some((name, kind)) = declared {
            let before = documents.partition_point(|(_, end)| *end <= start);
            if let Some((from, to)) = before.checked_sub(1).map(|index| documents[index])
                && source[to..start].trim().is_empty()
            {
                start = from;
            }
            declarations.push(Item {
                name,
                kind,
                start,
                end,
                inert: false,
            });
        }
        node.visit_children(|child| nodes.push((child, property)));
    }
}

#[cfg(test)]
mod tests {
    use crate::source_units::{Code, code};

    fn read(source: &str) -> Code {
        code("a.php", source).unwrap_or_else(|| panic!("parses: {source}"))
    }

    fn paths(code: &Code) -> Vec<(&str, &str)> {
        let declared = code.units.iter().skip(1);
        declared
            .map(|unit| (unit.kind.as_str(), unit.path.as_str()))
            .collect()
    }

    fn changed(before: &str, after: &str) -> Vec<String> {
        let (before, after) = (read(before), read(after));
        let before = before.by_path();
        let after = after.by_path();
        assert!(before.keys().eq(after.keys()), "{before:?} {after:?}");
        let changed = before
            .iter()
            .filter(|(path, unit)| after[*path].digest != unit.digest);
        changed.map(|(path, _)| (*path).to_owned()).collect()
    }

    #[test]
    fn everything_a_file_declares_is_named() {
        let code = read(
            r#"<?php
namespace A\B;
const X = 1;
function f() { return function () { return new class { function g() {} }; }; }
abstract class C {
    public string $name { get => 'n'; set(string $v) { $this->name = $v; } }
    public function __construct(public int $size { get => 1; }) {}
    abstract function h();
    function H2() { function inner() {} }
}
interface I { const Y = 2; function i(); }
trait T { static function t() {} }
enum E: string { case One = '1'; function e() {} }
if (X) { function late() {} }
"#,
        );
        assert_eq!(
            paths(&code),
            [
                ("function", "f"),
                ("class", "f::class@anonymous"),
                ("method", "f::class@anonymous::g"),
                ("class", "C"),
                ("get", "C::$name::get"),
                ("set", "C::$name::set"),
                ("constructor", "C::__construct"),
                ("get", "C::__construct::$size::get"),
                ("method", "C::h"),
                ("method", "C::H2"),
                ("function", "C::H2::inner"),
                ("interface", "I"),
                ("method", "I::i"),
                ("trait", "T"),
                ("method", "T::t"),
                ("enum", "E"),
                ("method", "E::e"),
                ("function", "late"),
            ]
        );
    }

    #[test]
    fn comments_and_prose_change_nothing() {
        let before = "<?php\n/**\n * Prices.\n *\n * @see Shop\n * @author A\n */\nclass P\n{\n    /** Of one. */\n    function of(int $c) { return $c; } // plain\n    # more\n}\n";
        let after = "<?php\n/* now */\n/**\n * Every price.\n * It has two lines.\n * @link https://example.com\n */\nclass P\n{\n    function of(int $c) { return $c; }\n\n}\n";
        assert_eq!(changed(before, after), Vec::<String>::new());
        assert_eq!(read(before).semantic, read(after).semantic);
        // Where one says something to Supercov, it is no longer prose.
        let asked = before.replace("// plain", "// supercov: plain");
        assert_eq!(changed(before, &asked), ["P"]);
    }

    #[test]
    fn what_a_program_reads_in_a_doc_comment_belongs_to_what_it_stands_before() {
        let source = |line: &str, prose: &str, kind: &str| {
            format!(
                "<?php\nclass P\n{{\n    /** @var {kind} */\n    public $all;\n\n    /**\n     * {prose}\n     *\n     * @phpstan-param list<{line}> $all\n     *   what they are\n     * @see {prose}\n     *   in full\n     * @Column(\n     *   type=\"int\"\n     * )\n     */\n    #[Pure]\n    function of($all) {{ return $all; }}\n\n    function other() {{}}\n}}\n"
            )
        };
        let before = source("Line", "Of all.", "array");
        assert_eq!(
            changed(&before, &source("Line", "Of everything.", "array")),
            Vec::<String>::new()
        );
        assert_eq!(
            changed(&before, &source("Row", "Of all.", "array")),
            ["P::of"]
        );
        assert_eq!(
            changed(&before, &source("Line", "Of all.", "Line[]")),
            ["P"]
        );
        assert_eq!(
            changed(&before, &before.replace("\"int\"", "\"text\"")),
            ["P::of"]
        );
        // The declaration begins where its doc comment does.
        let code = read(&before);
        assert_eq!(code.by_path()["P::of"].line, 7);
        assert_eq!(code.by_path()["P::other"].line, 21);
    }

    #[test]
    fn whitespace_counts_where_it_is_text() {
        let source = |space: &str| {
            format!(
                "<p>\n{space}\n</p>\n<?php\nfunction f($a) {{\n    return <<<X\n      a{space}\n\n      $a\n      X;\n}}\nfunction g() {{ return `ls{space}\n`; }}\nfunction h() {{\n{space}\n    return 1;{space}\n}}\n"
            )
        };
        assert_eq!(changed(&source(""), &source("  ")), ["", "f", "g"]);
    }

    /// `tests affected` compares these across runs: every stored PHP run
    /// reads as changed where one of them does.
    #[test]
    fn declaration_digests_are_pinned() {
        let code = read(
            "<?php\n// lead\nclass A\n{\n    /** @return int the size */\n    function run(int $x): int { return $x + strlen('a  b'); } # tail\n}\n",
        );
        let units = code.units.iter().map(|unit| unit.digest.as_str());
        let digests = [code.semantic.as_str(), code.structure.as_str()];
        assert_eq!(
            digests.into_iter().chain(units).collect::<Vec<_>>(),
            [
                "60a124c25901324ce63b9e7027016d62",
                "72eaf6d8d5c9d3566e098666533b40d5",
                "5333591167c23163ad5e7bee31796356",
                "f08fabadf6ba393e9adf797619999aff",
                "d5e5a595b0c89f581addd4d89e37546e",
            ]
        );
    }
}
