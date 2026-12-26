//! The byte ranges instrumentation needs, as mago's parser finds them.
//!
//!     ranges <list of files> > ranges.txt

use std::borrow::Cow;
use std::io::{BufWriter, Write};

use mago_allocator::LocalArena;
use mago_database::file::File;
use mago_span::HasSpan;
use mago_syntax::cst::{BinaryOperator, Expression, Node, Statement};
use mago_syntax::parser::parse_file;

fn inner<'a, 'b>(mut expression: &'b Expression<'a>) -> &'b Expression<'a> {
    while let Expression::Parenthesized(around) = expression {
        expression = around.expression;
    }
    expression
}

fn walk(node: &Node<'_, '_>, found: &mut Vec<(&'static str, u32, u32)>) {
    let mut add = |kind: &'static str, expression: &Expression<'_>| {
        let span = inner(expression).span();
        found.push((kind, span.start.offset, span.end.offset));
    };
    match node {
        Node::If(n) => add("condition", n.condition),
        Node::IfStatementBodyElseIfClause(n) => add("condition", n.condition),
        Node::IfColonDelimitedBodyElseIfClause(n) => add("condition", n.condition),
        Node::While(n) => add("condition", n.condition),
        Node::DoWhile(n) => add("condition", n.condition),
        Node::For(n) => {
            if let Some(last) = n.conditions.iter().last() {
                add("condition", last);
            }
        }
        Node::Conditional(n) => {
            add("condition", n.condition);
            if let Some(then) = n.then {
                add("way", then);
            }
            add("way", n.r#else);
        }
        Node::Binary(n) => {
            if matches!(n.operator, BinaryOperator::And(_) | BinaryOperator::Or(_) | BinaryOperator::LowAnd(_) | BinaryOperator::LowOr(_)) {
                add("operand", n.lhs);
                add("operand", n.rhs);
            }
        }
        Node::MatchExpressionArm(n) => {
            for condition in n.conditions.iter() {
                add("case", condition);
            }
            add("way", n.expression);
        }
        Node::MatchDefaultArm(n) => add("way", n.expression),
        Node::SwitchExpressionCase(n) => add("case", n.expression),
        Node::ArrowFunction(n) => add("way", n.expression),
        Node::Statement(statement) => {
            let kind = match statement {
                Statement::Expression(_) => "expression;",
                Statement::Return(_) => "return;",
                Statement::Echo(_) | Statement::EchoTag(_) => "echo;",
                Statement::Break(_) | Statement::Continue(_) => "break;",
                Statement::If(_) => "if;",
                Statement::Foreach(_) | Statement::For(_) | Statement::While(_) | Statement::DoWhile(_) => "loop;",
                Statement::Switch(_) => "switch;",
                Statement::Try(_) => "try;",
                Statement::Unset(_) | Statement::Global(_) | Statement::Static(_) => "other;",
                _ => "",
            };
            if !kind.is_empty() {
                let span = statement.span();
                found.push((kind, span.start.offset, span.end.offset));
            }
        }
        _ => {}
    }
    for child in node.children() {
        walk(&child, found);
    }
}

fn main() {
    let list = std::fs::read_to_string(std::env::args().nth(1).expect("a list of files")).expect("the list");
    let mut out = BufWriter::new(std::io::stdout().lock());
    let (mut files, mut bytes, mut parsing) = (0u32, 0usize, std::time::Duration::ZERO);
    for path in list.lines() {
        let text = std::fs::read(path).expect("the file");
        files += 1;
        bytes += text.len();
        let file = File::ephemeral(Cow::Owned(path.as_bytes().to_vec()), Cow::Owned(text));
        let arena = LocalArena::new();
        let started = std::time::Instant::now();
        let program = parse_file(&arena, &file);
        parsing += started.elapsed();
        writeln!(out, "F {} {}", program.errors.len(), path).unwrap();
        if let Some(error) = program.errors.first() {
            eprintln!("{path}: {error}");
            continue;
        }
        let mut found = Vec::new();
        walk(&Node::Program(program), &mut found);
        for (kind, start, end) in found {
            writeln!(out, "{kind} {start} {end}").unwrap();
        }
    }
    eprintln!("{files} files, {bytes} bytes, parsed in {parsing:?}");
}
