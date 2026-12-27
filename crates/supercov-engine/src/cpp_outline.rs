//! What a C or C++ file declares, for `crate::source_units`.
//!
//! Read as the instrumenter reads it: with the file's own macros put aside
//! and one branch of each `#if`. What is not understood belongs to what it
//! stands in, so that a change there is one of the whole file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::cpp_lex::Lexed;
use crate::cpp_macros::Macros;
use crate::source_units::{Item, Outline, universally_significant};

/// The comments between two tokens, but for what speaks to Supercov.
fn comments(source: &str, from: usize, to: usize, found: &mut Vec<(usize, usize)>) {
    let mut at = from;
    while let Some(start) = source[at..to].find('/').map(|start| at + start) {
        let text = &source[start..to];
        let length = if text.starts_with("/*") {
            text.find("*/").map_or(text.len(), |end| end + 2)
        } else {
            // A `\` at a line's end has the next go on.
            let ends = text.match_indices('\n').map(|(end, _)| end);
            let mut ends = ends.filter(|end| !text[..*end].trim_end_matches('\r').ends_with('\\'));
            ends.next().unwrap_or(text.len())
        };
        at = start + length;
        if !universally_significant(&source[start..at]) {
            found.push((start, at));
        }
    }
}

fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn children(node: Node) -> Vec<Node> {
    node.named_children(&mut node.walk()).collect()
}

/// The declarator in a declarator that has the name.
fn innermost(declarator: Node) -> Node {
    let mut at = declarator;
    loop {
        let inner = at.child_by_field_name("declarator");
        // `T &&a` and `T...a` say so of no field.
        let of_a_reference = matches!(
            at.kind(),
            "reference_declarator" | "variadic_declarator" | "parenthesized_declarator"
        );
        let inner = inner.or_else(|| at.named_child(0).filter(|_| of_a_reference));
        let Some(inner) = inner else {
            return at;
        };
        at = inner;
    }
}

/// `int *, const T &`: what tells an overload from another.
fn parameters(source: &str, list: Node) -> String {
    let one = |parameter: &Node| {
        let declarator = parameter.child_by_field_name("declarator");
        let end = parameter
            .child_by_field_name("default_value")
            .map_or(parameter.end_byte(), |value| value.start_byte());
        let named = declarator.map(innermost);
        let named = named.filter(|name| name.kind().ends_with("identifier"));
        let text = match named {
            Some(name) => format!(
                "{}{}",
                &source[parameter.start_byte()..name.start_byte()],
                &source[name.end_byte()..end]
            ),
            None => source[parameter.start_byte()..end].to_owned(),
        };
        collapsed(text.trim_end().trim_end_matches('='))
    };
    let all = children(list);
    let all = all.iter().filter(|one| one.kind() != "comment").map(one);
    all.collect::<Vec<_>>().join(", ")
}

/// A function's name, with what it takes, and what kind it is.
fn function<'n>(source: &str, node: Node<'n>, of_a_type: bool) -> Option<(String, &'static str)> {
    let inner = |node: Node<'n>| node.child_by_field_name("declarator");
    let mut declarators = std::iter::successors(inner(node), |declarator| {
        inner(*declarator).or_else(|| declarator.named_child(0))
    });
    let declarator = declarators.find(|one| one.kind() == "function_declarator")?;
    let text = |name: Node| collapsed(&source[name.byte_range()]);
    let name = inner(declarator).map_or(String::new(), text);
    let list = declarator.child_by_field_name("parameters");
    let list = list.map_or(String::new(), |list| parameters(source, list));
    let kind = if of_a_type || name.contains("::") {
        "method"
    } else {
        "function"
    };
    Some((format!("{name}({list})"), kind))
}

fn is_a_scope(node: Node) -> bool {
    matches!(node.kind(), "translation_unit" | "declaration_list")
}

pub(crate) fn outline(source: &str, cpp: bool) -> Outline {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut strings = Vec::new();
    let mut at = 0;
    let lexed = Lexed::of(bytes);
    for token in &lexed.tokens {
        comments(source, at, token.start, &mut found);
        if bytes[token.start..token.end].contains(&b'"') {
            strings.push((token.start, token.end));
        }
        at = token.end;
    }
    comments(source, at, source.len(), &mut found);

    let mut macros = Macros::default();
    macros.collect(bytes);
    macros.classify();
    let masked = macros.mask(bytes);
    let mut parser = Parser::new();
    let grammar = if cpp {
        tree_sitter_cpp::LANGUAGE
    } else {
        tree_sitter_c::LANGUAGE
    };
    let language = parser.set_language(&grammar.into());
    language.expect("the grammar is of this parser's version");
    let tree = parser.parse(lexed.to_parse(&masked.text), None);
    let tree = tree.expect("a parser with a language and no limit parses");

    let mut declarations = Vec::new();
    // Each with where its declaration begins, and whether it is of a type.
    let of_the_file = children(tree.root_node()).into_iter().rev();
    let of_the_file = of_the_file.map(|child| (child, None, false));
    let mut left = of_the_file.collect::<Vec<_>>();
    while let Some((node, begins, of_a_type)) = left.pop() {
        let start = begins.unwrap_or(node.start_byte());
        let mut begun = None;
        let body = node.child_by_field_name("body");
        let mut inside = of_a_type;
        let declared = match node.kind() {
            "function_definition" if !node.has_error() => function(source, node, of_a_type),
            // `TEST_CASE("a name") { … }` is a call and a block.
            "compound_statement" if node.parent().is_some_and(is_a_scope) => {
                let call = node.prev_named_sibling();
                let call = call.filter(|call| call.kind() == "expression_statement");
                begun = call.map(|call| call.start_byte());
                call.map(|call| (collapsed(&source[call.byte_range()]), "test"))
            }
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier"
                if body.is_some() =>
            {
                inside = true;
                let kind = match node.kind() {
                    "class_specifier" => "class",
                    "struct_specifier" => "struct",
                    "union_specifier" => "union",
                    _ => "enum",
                };
                let name = node.child_by_field_name("name");
                let name = name.map(|name| collapsed(&source[name.byte_range()]));
                name.map(|name| (name, kind))
            }
            _ => None,
        };
        let begins = (node.kind() == "template_declaration").then_some(start);
        // What a function declares is a part of it.
        let ends = declared.is_some()
            && matches!(node.kind(), "function_definition" | "compound_statement");
        if let Some((name, kind)) = declared {
            declarations.push(Item {
                name,
                kind,
                start: begun.unwrap_or(start),
                end: node.end_byte(),
                inert: false,
            });
        }
        if !ends {
            let inner = children(node).into_iter().rev();
            left.extend(inner.map(|child| (child, begins, inside)));
        }
    }
    Outline {
        comments: found,
        strings,
        declarations,
        separator: "::",
    }
}

/// The files that include each of `changed`, or include one that does. A name
/// is that of every file it may be: which directories a compiler was told of
/// is not asked.
pub(crate) fn includers<'a>(
    root: &Path,
    files: impl IntoIterator<Item = &'a str>,
    changed: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let changed = changed.into_iter().collect::<Vec<_>>();
    let is_ours = |file: &&str| {
        let ending = file.rsplit_once('.').map_or("", |(_, ending)| ending);
        crate::cpp_project::is_source_ending(ending)
    };
    let changed = changed.into_iter().filter(is_ours).collect::<Vec<_>>();
    if changed.is_empty() {
        return BTreeMap::new();
    }
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    // By the last part of what is included: the rest of it, and who does.
    let mut by_name = HashMap::<String, Vec<(String, &str)>>::new();
    for file in files.into_iter().filter(is_ours) {
        // fault-site: cpp-outline.includers
        let source = std::fs::read(root.join(file)).unwrap_or_default();
        for line in crate::cpp_project::includes(&source) {
            let line = String::from_utf8_lossy(line);
            let Some(included) = line.split(['"', '<', '>']).nth(1) else {
                continue;
            };
            let parts = included
                .split('/')
                .filter(|part| !matches!(*part, "." | ".."));
            let included = parts.collect::<Vec<_>>().join("/");
            by_name
                .entry(name(&included))
                .or_default()
                .push((included, file));
        }
    }
    let of = |changed: &'a str| {
        let mut found = BTreeSet::new();
        let mut left = Vec::new();
        let mut file = changed;
        loop {
            for (included, by) in by_name.get(&name(file)).into_iter().flatten() {
                let before = file.strip_suffix(included.as_str());
                let is_it = before.is_some_and(|before| before.is_empty() || before.ends_with('/'));
                if is_it && found.insert(*by) {
                    left.push(by);
                }
            }
            let Some(next) = left.pop() else {
                break;
            };
            file = next;
        }
        (changed, found)
    };
    changed.into_iter().map(of).collect()
}

#[cfg(test)]
mod tests {
    use crate::source_units::{Code, code};

    fn read(source: &str) -> Code {
        code("a.cpp", source).unwrap()
    }

    fn declared(path: &str, source: &str) -> Vec<String> {
        let units = code(path, source).unwrap().units.into_iter().skip(1);
        units
            .map(|unit| format!("{} {} {}", unit.kind, unit.path, unit.line))
            .collect()
    }

    fn changed(before: &str, after: &str) -> Vec<String> {
        let (before, after) = (read(before), read(after));
        let (before, after) = (before.by_path(), after.by_path());
        assert!(before.keys().eq(after.keys()), "{before:?} {after:?}");
        let changed = before.iter();
        let changed = changed.filter(|(path, unit)| after[*path].digest != unit.digest);
        changed.map(|(path, _)| (*path).to_owned()).collect()
    }

    #[test]
    fn everything_a_file_declares_is_named() {
        let source = "#include <a.h>
#define API
namespace shop {
enum class Kind : char { one, two };
template <typename T>
class API Price : public Base {
public:
    explicit Price(int start = 1) : start_(start) {}
    ~Price() = default;
    int of(const T &one, int (*with)(int), int rest[2], T &&...more) const { return 1; }
    int of() { struct In { int f() { return 1; } }; return [] { return 2; }(); }
    bool operator==(const Price &) const { return true; }
    struct Line { int size() const { return 3; } };
private:
    int start_;
};
template <typename T>
int Price<T>::late(unsigned long) { return 1; }
}
#ifdef A
static int *twice(void) { return 0; }
#else
static int *twice(void) { return 1; }
#endif
extern \"C\" { union Both { int a; }; }
int old(a) int a; { return a; }
TEST(Prices, AreRight) { check(1); }
TEST_CASE(\"prices are right\") { check(1); }
";
        assert_eq!(
            declared("a.cpp", source),
            [
                "enum Kind 4",
                "class Price 5",
                "method Price::Price(int) 8",
                "method Price::~Price() 9",
                "method Price::of(const T &, int (*)(int), int [2], T &&...) 10",
                "method Price::of() 11",
                "method Price::operator==(const Price &) 12",
                "struct Price::Line 13",
                "method Price::Line::size() 13",
                "method Price<T>::late(unsigned long) 17",
                "function twice(void) 21",
                "function twice(void)#2 23",
                "union Both 25",
                "function TEST(Prices, AreRight) 27",
                "test TEST_CASE(\"prices are right\") 28",
            ]
        );
        assert_eq!(declared("a.cpp", ""), Vec::<String>::new());
        assert_eq!(
            declared(
                "a.cpp",
                "struct A { operator int() { return 1; } };\nint f() { return = ; }\n"
            ),
            ["struct A 1"]
        );
        let c = "struct class { int new; };\nint this(struct class *new) { return new->new; }\n";
        assert_eq!(
            declared("a.c", c),
            ["struct class 1", "function this(struct class *) 2"]
        );
    }

    #[test]
    fn a_change_is_one_of_the_declaration_it_is_in() {
        let source = "#define SIZE 1
int of(int a) { return a + 2; }
class C { int b = 3; int d() { return 4; } };
TEST_CASE(\"a\") { check(5); }
int broken( { return 6; }
";
        let of = |number: &str| changed(source, &source.replace(number, "0"));
        assert_eq!(of("1"), [""]);
        assert_eq!(of("2"), ["of(int)"]);
        assert_eq!(of("3"), ["C"]);
        assert_eq!(of("4"), ["C::d()"]);
        assert_eq!(of("5"), ["TEST_CASE(\"a\")"]);
        assert_eq!(of("6"), [""]);
    }

    #[test]
    fn a_header_is_a_part_of_what_includes_it() {
        let directory = tempfile::tempdir().unwrap();
        let files = [
            ("inc/a/limits.h", "#define LIMIT 1\n"),
            ("inc/b/limits.h", "#define LIMIT 2\n"),
            (
                "inc/a/all.h",
                "# include \"./limits.h\"\n#include \"all.h\"\n",
            ),
            ("src/one.c", "#include <a/all.h>\n"),
            (
                "src/two.c",
                "#include \"../inc/b/limits.h\"\n#include LIMITS\n",
            ),
            ("src/none.c", "int none;\n"),
            ("README.md", "#include <a/all.h>\n"),
        ];
        for (file, text) in files {
            let path = directory.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let names = files.map(|(file, _)| file);
        let of = |changed: &[&'static str]| {
            let found = super::includers(directory.path(), names, changed.iter().copied());
            let found = found.into_iter();
            found
                .map(|(file, by)| (file, by.into_iter().collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(&["inc/a/limits.h", "inc/b/limits.h", "src/none.c"]),
            [
                ("inc/a/limits.h", vec!["inc/a/all.h", "src/one.c"]),
                // `./limits.h` may be either to who does not know where it is.
                (
                    "inc/b/limits.h",
                    vec!["inc/a/all.h", "src/one.c", "src/two.c"]
                ),
                ("src/none.c", vec![]),
            ]
        );
        assert_eq!(of(&["README.md"]), []);
        // `x-all.h` ends as `all.h` does and is another.
        assert_eq!(of(&["inc/a/x-all.h"]), [("inc/a/x-all.h", vec![])]);
        // So does `x-inc/b/limits.h` as `inc/b/limits.h`.
        assert_eq!(
            of(&["x-inc/b/limits.h"]),
            [("x-inc/b/limits.h", vec!["inc/a/all.h", "src/one.c"])]
        );
        let nobody = super::includers(directory.path(), [], ["a.h"]);
        assert!(nobody["a.h"].is_empty());
    }

    #[test]
    fn comments_change_nothing_and_text_does() {
        let source = "/* one */ int a; // two \\\n three\n\nconst char *b = \"// d\";\nint c = 4 / 2; // last";
        let bare = "int a;\nconst char *b = \"// d\";\nint c = 4 / 2;";
        assert_eq!(changed(source, bare), Vec::<String>::new());
        assert_eq!(read(source).semantic, read(bare).semantic);
        assert_eq!(changed(source, &source.replace("// d", "// e")), [""]);
        // Where one says something to Supercov, it is no longer prose.
        assert_eq!(changed(source, &source.replace("last", "supercov")), [""]);
    }
}
