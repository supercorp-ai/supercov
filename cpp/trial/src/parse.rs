//! For looking at the rewriter by itself: what does not parse, and what a file becomes.

use crate::mask::Macros;
use crate::rewrite::{File, Mode};
use std::collections::HashSet;
use tree_sitter::{Node, Parser};

fn errors(node: Node, out: &mut Vec<(usize, usize, usize, usize)>) {
    if node.is_error() || node.is_missing() {
        out.push((node.start_position().row + 1, node.end_position().row + 1, node.start_byte(), node.end_byte()));
        return;
    }
    if node.has_error() {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            errors(child, out);
        }
    }
}

pub fn check(arguments: &[String]) {
    let verbose = arguments.iter().any(|a| a == "-v");
    let files: Vec<&String> = arguments.iter().filter(|a| *a != "-v").collect();
    let mut macros = Macros::default();
    for file in &files {
        macros.collect(&std::fs::read(file).unwrap());
    }
    macros.classify();
    let mut total = (0, 0, 0);
    let started = std::time::Instant::now();
    for file in files {
        let source = std::fs::read(file).unwrap();
        let (masked, _, _) = macros.mask(&source);
        let mut parser = Parser::new();
        let language = if file.ends_with(".c") { tree_sitter_c::LANGUAGE } else { tree_sitter_cpp::LANGUAGE };
        parser.set_language(&language.into()).unwrap();
        let tree = parser.parse(&masked, None).unwrap();
        let mut found = vec![];
        errors(tree.root_node(), &mut found);
        let bytes: usize = found.iter().map(|x| x.3 - x.2).sum();
        total = (total.0 + source.len(), total.1 + found.len(), total.2 + bytes);
        if !found.is_empty() {
            println!("{file}: {} errors, {bytes} of {} bytes", found.len(), source.len());
        }
        for x in found.iter().filter(|_| verbose) {
            let from = source[..x.2].iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1);
            let to = source[x.2..].iter().position(|b| *b == b'\n').map_or(source.len(), |p| p + x.2);
            let text = |a: usize, b: usize| String::from_utf8_lossy(&source[a..b]).replace('\n', "~");
            println!("   {}-{} [{}] {}", x.0, x.1, text(x.2, x.3.min(x.2 + 40)), text(from, to.min(from + 150)).trim());
        }
    }
    println!("total {} bytes, {} errors, {} bytes in errors, {:?}", total.0, total.1, total.2, started.elapsed());
}

/// rewrite coverage|mutants <file> [files with macros]
pub fn show(arguments: &[String]) {
    let mode = Mode { coverage: arguments[0] == "coverage", mutants: arguments[0] == "mutants" };
    let mut macros = Macros::default();
    for file in &arguments[1..] {
        macros.collect(&std::fs::read(file).unwrap());
    }
    macros.classify();
    let source = std::fs::read(&arguments[1]).unwrap();
    let file = File::plan(&source, !arguments[1].ends_with(".c"), &macros, mode, 0, 0);
    let (text, _) = file.write(&HashSet::new());
    print!("{text}");
    eprintln!(
        "{} hits, {} mutants, {} statements, {} decisions, {} functions, {} parse errors, {} to {} bytes",
        file.plan.hits, file.plan.mutants.len(), file.plan.statements.len(), file.plan.decisions.len(), file.plan.functions.len(),
        file.plan.parse_errors, source.len(), text.len()
    );
}

struct Loss {
    files: usize,
    bytes: usize,
    lost: usize,
    functions: usize,
    broken: usize,
}

fn functions(node: Node, loss: &mut Loss) {
    if node.is_error() {
        loss.lost += node.end_byte() - node.start_byte();
        return;
    }
    if node.kind() == "function_definition" {
        loss.functions += 1;
        if node.has_error() {
            loss.broken += 1;
            let mut found = vec![];
            errors(node, &mut found);
            loss.lost += found.iter().map(|x| x.3 - x.2).sum::<usize>();
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        functions(child, loss);
    }
}

/// survey <directory>...: how much of other projects parses, with and without the masking
pub fn survey(arguments: &[String]) {
    for directory in arguments {
        let root = std::path::Path::new(directory);
        let files: Vec<_> = crate::project::list(root, &[]).into_iter().filter(|f| crate::project::is_source(f)).collect();
        let sources: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|f| (f.to_string_lossy().to_string(), std::fs::read(root.join(f)).unwrap_or_default()))
            .filter(|(_, s)| s.len() < 4_000_000 && std::str::from_utf8(s).is_ok())
            .collect();
        let has_cpp = sources.iter().any(|(n, _)| !n.ends_with(".c") && !n.ends_with(".h") && !n.ends_with(".inc"));
        let mut macros = Macros::default();
        for (_, source) in &sources {
            macros.collect(source);
        }
        macros.classify();
        let mut line = format!("{directory}");
        for masked in [false, true] {
            let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
            let losses = crate::project::parallel(sources.len(), workers, |i| {
                let (name, source) = &sources[i];
                let text = if masked { macros.mask(source).0 } else { source.clone() };
                let mut parser = Parser::new();
                let language = if name.ends_with(".c") || (!has_cpp && name.ends_with(".h")) { tree_sitter_c::LANGUAGE } else { tree_sitter_cpp::LANGUAGE };
                parser.set_language(&language.into()).unwrap();
                let tree = parser.parse(&text, None).unwrap();
                let mut loss = Loss { files: 1, bytes: source.len(), lost: 0, functions: 0, broken: 0 };
                functions(tree.root_node(), &mut loss);
                loss
            });
            let sum = |f: fn(&Loss) -> usize| losses.iter().map(f).sum::<usize>();
            if !masked {
                line += &format!("\t{}\t{}", sum(|l| l.files), sum(|l| l.bytes));
            }
            line += &format!("\t{}\t{}\t{}", sum(|l| l.functions), sum(|l| l.broken), sum(|l| l.lost));
        }
        println!("{line}");
    }
}
