//! What a Dart file declares, for `crate::source_units`.

use tree_sitter::Node;

use crate::dart_instrumenter::{child, children, constructs, field, name_of_class, parse, part_of};
use crate::source_units::{Item, Outline, universally_significant};

/// Whether the program depends on a comment: `// @dart=2.19` says which
/// version of the language the file is written in.
fn read_by_dart(comment: &str) -> bool {
    let said = comment.trim_start_matches(['/', ' ', '\t']);
    said.strip_prefix("@dart")
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// What a class's member is called and what it is: `None` for its fields,
/// which are the class's.
fn member(node: Node, source: &str) -> Option<(String, &'static str)> {
    let signature = match child(node, "declaration") {
        Some(declaration) => children(declaration)
            .into_iter()
            .find(|part| part.kind().ends_with("_signature"))?,
        None => {
            let method = child(node, "method_declaration").expect("a member is one of two");
            // What a constructor starts its fields with comes after it.
            children(part_of(method, "signature"))[0]
        }
    };
    let class = node.parent().and_then(|body| body.parent());
    let class = class.expect("a member is in a class's body");
    let kind = match signature.kind() {
        "getter_signature" => "get",
        "setter_signature" => "set",
        "function_signature" | "operator_signature" => "method",
        _ if !constructs(signature, class, source) => "method",
        _ => "constructor",
    };
    if kind == "constructor" {
        // `A.named` of the class `A`: Dart calls the one without a name `new`.
        let mut cursor = signature.walk();
        let names = signature.children_by_field_name("name", &mut cursor);
        let names = names.map(|name| written(name, source)).collect::<Vec<_>>();
        let own = name_of_class(class).map(|name| written(name, source));
        let name = match names.as_slice() {
            [only] if Some(only) != own.as_ref() => only.clone(),
            [_, .., last] => last.clone(),
            _ => "new".to_owned(),
        };
        return Some((name, kind));
    }
    named(signature, source).map(|name| (name, kind))
}

/// The name a node declares.
fn named(node: Node, source: &str) -> Option<String> {
    if let Some(operator) = child(node, "operator") {
        let parameters = part_of(node, "parameters");
        let written = &source[operator.end_byte()..parameters.start_byte()];
        return Some(format!("operator {}", written.trim()));
    }
    let name = node.child_by_field_name("name")?;
    Some(written(name, source))
}

fn written(node: Node, source: &str) -> String {
    source[node.byte_range()].to_owned()
}

/// The outline of a file, or `None` where the parser refuses it.
pub(crate) fn outline(source: &str) -> Option<Outline> {
    let tree = parse(source).ok()?;
    let mut outline = Outline {
        comments: Vec::new(),
        strings: Vec::new(),
        declarations: Vec::new(),
        separator: ".",
    };
    let mut nodes = vec![tree.root_node()];
    loop {
        let Some(node) = nodes.pop() else {
            return Some(outline);
        };
        let declared = match node.kind() {
            "comment"
            | "block_comment"
            | "documentation_comment"
            | "documentation_block_comment" => {
                let text = &source[node.byte_range()];
                if !universally_significant(text) && !read_by_dart(text) {
                    outline.comments.push((node.start_byte(), node.end_byte()));
                }
                continue;
            }
            "string_literal" => {
                outline.strings.push((node.start_byte(), node.end_byte()));
                None
            }
            "function_declaration"
            | "getter_declaration"
            | "setter_declaration"
            | "external_function_declaration"
            | "external_getter_declaration"
            | "external_setter_declaration"
            | "local_function_declaration" => {
                let signature = children(node)
                    .into_iter()
                    .find(|part| part.kind().ends_with("_signature"));
                let name = signature.and_then(|signature| named(signature, source));
                let kind = match signature.map(|signature| signature.kind()) {
                    Some("getter_signature") => "get",
                    Some("setter_signature") => "set",
                    _ => "function",
                };
                name.map(|name| (name, kind))
            }
            "member_declaration" => member(node, source),
            "class_declaration" => {
                // `class A = B with C;` has its name in there.
                let name = match child(node, "mixin_application_class") {
                    Some(applied) => child(applied, "identifier").map(|name| written(name, source)),
                    None => named(node, source),
                };
                name.map(|name| (name, "class"))
            }
            "mixin_declaration" => named(node, source).map(|name| (name, "mixin")),
            "enum_declaration" => named(node, source).map(|name| (name, "enum")),
            "extension_type_declaration" => extended(node, source).map(|name| (name, "class")),
            "extension_declaration" => {
                let name = named(node, source).or_else(|| extended(node, source));
                name.map(|name| (name, "extension"))
            }
            _ => None,
        };
        if let Some((name, kind)) = declared {
            outline.declarations.push(Item {
                name,
                kind,
                start: node.start_byte(),
                end: node.end_byte(),
                inert: false,
            });
        }
        let mut cursor = node.walk();
        nodes.extend(node.named_children(&mut cursor));
    }
}

/// What an extension without a name is of, `on int`, and what an extension
/// type is called.
fn extended(node: Node, source: &str) -> Option<String> {
    if let Some(name) = child(node, "extension_type_name") {
        let written = &source[name.byte_range()];
        let end = written
            .find(|character: char| !character.is_alphanumeric() && !"_$.".contains(character));
        return Some(written[..end.unwrap_or(written.len())].to_owned());
    }
    let class = field(node, "class").map(|class| {
        let written = source[class.byte_range()].split_whitespace();
        format!("on {}", written.collect::<Vec<_>>().join(" "))
    });
    class.or_else(|| named(node, source))
}

/// What a file's program is made of beside it, as it is written there.
#[derive(Debug, Clone, Default)]
pub(crate) struct DartLoads {
    /// What it imports, exports and has as its parts.
    pub uris: Vec<String>,
    /// Dart files its strings name.
    pub named: Vec<String>,
    /// Whether it starts isolates or programs that no string names.
    pub starts: bool,
}

/// What loads for `source`: `None` where that cannot be read.
pub(crate) fn loads(source: &str) -> Option<DartLoads> {
    let tree = parse(source).ok()?;
    let mut loads = DartLoads::default();
    let mut programs = false;
    let mut nodes = vec![(tree.root_node(), false)];
    loop {
        let Some((node, directive)) = nodes.pop() else {
            loads.starts |= programs && loads.named.is_empty();
            return Some(loads);
        };
        let text = &source[node.byte_range()];
        match node.kind() {
            "string_literal" => {
                let text = text.trim_matches(['r', '\'', '"']).to_owned();
                if directive {
                    loads.uris.push(text);
                } else if text.ends_with(".dart") {
                    loads.named.push(text);
                }
                continue;
            }
            "identifier" => {
                programs |= text == "Process";
                loads.starts |= matches!(text, "spawnUri" | "spawnHybridUri" | "spawnHybridCode");
            }
            _ => {}
        }
        let directive = matches!(node.kind(), "import_or_export" | "part_directive") || directive;
        let mut cursor = node.walk();
        let parts = node.named_children(&mut cursor);
        // What `if (dart.library.io == 'true')` compares is no file.
        nodes.extend(
            parts
                .filter(|part| !directive || part.kind() != "uri_test")
                .map(|part| (part, directive)),
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::source_units::{Code, code};

    fn read(source: &str) -> Code {
        code("a.dart", source).unwrap_or_else(|| panic!("parses: {source}"))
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
            r#"library a;
import 'dart:io';
const x = 1;
@pragma('vm:entry-point')
int f() { int g() => 1; return [1].map((e) { int h() => e; return h(); }).first + g(); }
int get p => 2;
set p(int v) {}
external int native();
class A<T> extends B with C {
  final int y;
  const A(this.y);
  A.named(this.y) : super();
  A.made() : y = 1 { s(); }
  factory A.of() => A(1);
  factory A.other() = D;
  static void s() {}
  int get z => y;
  set z(int v) {}
  A operator +(A o) => o;
  int operator [](int i) => i;
  void abstracted();
  external void outside();
  bare();
  loose() {}
}
class M = Object with C;
class const Q(final int r) { this : assert(r > 1); new two() : this(2); factory three() => two(); }
mixin N on A { void m() {} }
enum E { one, two; void e() {} }
extension Twice on int { int twice() => this * 2; }
extension on List<int> { int sum() => 0; }
extension on num;
extension type _Id$2<T>.of(int v) { _Id$2.zero() : v = 0; _Id$2() : v = 1; int get w => v; }
typedef F = void Function();
"#,
        );
        let declared = code.units.iter().skip(1);
        assert_eq!(
            declared
                .map(|unit| (unit.kind.as_str(), unit.path.as_str()))
                .collect::<Vec<_>>(),
            [
                ("function", "f"),
                ("function", "f.g"),
                ("function", "f.h"),
                ("get", "p"),
                ("set", "p#2"),
                ("function", "native"),
                ("class", "A"),
                ("constructor", "A.new"),
                ("constructor", "A.named"),
                ("constructor", "A.made"),
                ("constructor", "A.of"),
                ("constructor", "A.other"),
                ("method", "A.s"),
                ("get", "A.z"),
                ("set", "A.z#2"),
                ("method", "A.operator +"),
                ("method", "A.operator []"),
                ("method", "A.abstracted"),
                ("method", "A.outside"),
                ("method", "A.bare"),
                ("method", "A.loose"),
                ("class", "M"),
                ("class", "Q"),
                ("constructor", "Q.new"),
                ("constructor", "Q.two"),
                ("constructor", "Q.three"),
                ("mixin", "N"),
                ("method", "N.m"),
                ("enum", "E"),
                ("method", "E.e"),
                ("extension", "Twice"),
                ("method", "Twice.twice"),
                ("extension", "on List<int>"),
                ("method", "on List<int>.sum"),
                ("extension", "on num"),
                ("class", "_Id$2"),
                ("constructor", "_Id$2.zero"),
                ("constructor", "_Id$2.new"),
                ("get", "_Id$2.w"),
            ]
        );
    }

    /// What a file adds to an extension or a type of another.
    #[test]
    fn an_augmented_extension_has_the_name_of_what_it_adds_to() {
        for (source, path) in [
            ("augment extension type Late { int get x => 1; }\n", "Late"),
            ("augment extension More { int get x => 1; }\n", "More"),
            ("extension type _Id$2<T>.of(int v);\n", "_Id$2"),
            ("extension on num;\n", "on num"),
        ] {
            let code = read(source);
            assert_eq!(code.units[1].path, path, "{source}");
        }
    }

    #[test]
    fn comments_and_blank_lines_change_nothing_and_what_dart_reads_does() {
        let before = "// @dart=3.0\n/// Prices.\nclass P {\n  /// Of one.\n  int of(int c) => c; // plain\n\n  String s() => '''a\n\n  b''';\n}\n";
        let after = "// @dart=3.0\n/* Every price. */\nclass P {\n  int of(int c) => c;\n  String s() => '''a\n\n  b''';\n}\n";
        assert_eq!(changed(before, after), Vec::<String>::new());
        assert_eq!(read(before).semantic, read(after).semantic);
        assert_eq!(changed(before, &before.replace("3.0", "3.1")), [""]);
        assert_eq!(changed(before, &before.replace("a\n\n", "a\n")), ["P.s"]);
        assert_eq!(
            changed(before, &before.replace("=> c", "=> c + 1")),
            ["P.of"]
        );
        let asked = before.replace("// plain", "// supercov: plain");
        assert_eq!(changed(before, &asked), ["P"]);
    }

    /// `tests affected` compares these across runs: every stored Dart run
    /// reads as changed where one of them does.
    #[test]
    fn declaration_digests_are_pinned() {
        let code = read(
            "// lead\nclass A {\n  /// The size.\n  int run(int x) => x + 'a  b'.length; // tail\n}\n",
        );
        let units = code.units.iter().map(|unit| unit.digest.as_str());
        let digests = [code.semantic.as_str(), code.structure.as_str()];
        assert_eq!(
            digests.into_iter().chain(units).collect::<Vec<_>>(),
            [
                "383b7ff078c4a62ba2160a2587bf026e",
                "0e1feab97b5a9edee60a75e69fe6f042",
                "67ebbd370daa02ba9aadd05d8e091e86",
                "7d0d0741d67265c777561d2f87ce9bd2",
                "d6f443e4b3c9c5c4b879e0ce83f75976",
            ]
        );
    }
}
