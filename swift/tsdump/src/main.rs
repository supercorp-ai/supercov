//! Prints the parts of Swift files that instrumentation needs, as
//! tree-sitter's grammar finds them: one `kind start end` line each, in bytes.
//! `ssdump` prints the same facts from SwiftSyntax.
use std::io::Write;
use tree_sitter::{Node, Parser};

fn sexp(node: Node, depth: usize, out: &mut String) {
    let mut cursor = node.walk();
    for (i, child) in node.children(&mut cursor).enumerate() {
        let field = node.field_name_for_child(i as u32).unwrap_or("");
        if child.is_named() || !field.is_empty() {
            out.push_str(&format!("{}{}{}{} [{}..{}]\n", "  ".repeat(depth), field, if field.is_empty() { "" } else { ": " }, child.kind(), child.start_byte(), child.end_byte()));
            sexp(child, depth + 1, out);
        }
    }
}

struct Dump<'a> { source: &'a str, facts: Vec<String> }

impl Dump<'_> {
    fn fact(&mut self, kind: &str, node: Node) { self.facts.push(format!("{kind} {} {}", node.start_byte(), node.end_byte())); }

    fn braces(&mut self, node: Node) {
        let mut cursor = node.walk();
        let open = node.children(&mut cursor).find(|c| c.kind() == "{");
        let close = node.children(&mut cursor).filter(|c| c.kind() == "}").last();
        if let (Some(open), Some(close)) = (open, close) { self.facts.push(format!("body {} {}", open.start_byte(), close.end_byte())); }
    }

    fn walk(&mut self, node: Node) {
        let kind = node.kind();
        match kind {
            "function_body" | "computed_getter" | "computed_setter" | "computed_modify" | "willset_clause" | "didset_clause" => self.braces(node),
            "computed_property" => {
                let mut cursor = node.walk();
                let accessors = node.children(&mut cursor).any(|c| matches!(c.kind(), "computed_getter" | "computed_setter" | "computed_modify"));
                if !accessors { self.braces(node); }
            }
            "lambda_literal" => self.fact("closure", node),
            "statements" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if !matches!(child.kind(), "comment" | "multiline_comment" | "directive" | "diagnostic") { self.fact("stmt", child); }
                }
            }
            "if_statement" => self.fact("if", node),
            "guard_statement" => self.fact("guard", node),
            "while_statement" => self.fact("while", node),
            "repeat_while_statement" => self.fact("repeat", node),
            "for_statement" => self.fact("for", node),
            "switch_statement" => self.fact("switch", node),
            "switch_entry" => self.facts.push(format!("case {} 0", node.start_byte())),
            "catch_block" => self.fact("catch", node),
            "ternary_expression" => {
                for (field, name) in [("condition", "tern-cond"), ("if_true", "tern-then"), ("if_false", "tern-else")] {
                    if let Some(part) = node.child_by_field_name(field) { self.fact(name, part); }
                }
            }
            "conjunction_expression" | "disjunction_expression" => {
                if let Some(op) = node.child_by_field_name("op") { self.fact(if kind.starts_with('c') { "and" } else { "or" }, op); }
                if let Some(l) = node.child_by_field_name("lhs") { self.fact("bool-lhs", l); }
                if let Some(r) = node.child_by_field_name("rhs") { self.fact("bool-rhs", r); }
            }
            "comparison_expression" | "equality_expression" => {
                if let (Some(l), Some(r)) = (node.child_by_field_name("lhs"), node.child_by_field_name("rhs")) { self.facts.push(format!("cmp {} {}", l.start_byte(), r.end_byte())); }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        for child in children { self.walk(child); }
        let _ = self.source;
    }
}

fn errors(node: Node, out: &mut Vec<(usize, usize, usize)>) {
    if node.is_error() || node.is_missing() { out.push((node.start_position().row + 1, node.start_byte(), node.end_byte())); return; }
    if !node.has_error() { return; }
    let mut cursor = node.walk();
    let children: Vec<_> = node.children(&mut cursor).collect();
    for child in children { errors(child, out); }
}

fn main() {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let tree_only = args.first().is_some_and(|a| a == "--tree");
    if tree_only { args.remove(0); }
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_swift::LANGUAGE.into()).unwrap();
    let out = std::io::stdout();
    let mut out = out.lock();
    let list = if args.len() == 1 && args[0] == "-" { std::io::read_to_string(std::io::stdin()).unwrap().lines().map(str::to_owned).collect() } else { args };
    for path in list {
        let Ok(source) = std::fs::read_to_string(&path) else { continue };
        let tree = parser.parse(&source, None).unwrap();
        if tree_only { let mut text = String::new(); sexp(tree.root_node(), 0, &mut text); write!(out, "{text}").unwrap(); continue; }
        let mut bad = Vec::new();
        errors(tree.root_node(), &mut bad);
        writeln!(out, "file {path} {} {}", bad.len(), source.len()).unwrap();
        for (line, start, end) in &bad { writeln!(out, "error {line} {start} {end}").unwrap(); }
        let mut dump = Dump { source: &source, facts: Vec::new() };
        dump.walk(tree.root_node());
        for fact in dump.facts { writeln!(out, "{fact}").unwrap(); }
    }
}
