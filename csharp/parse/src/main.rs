//! Parses the C# files listed on standard input with the parser a Rust rewriter would use.
use std::io::BufRead;
use std::time::Instant;

fn errors(node: tree_sitter::Node, found: &mut Vec<usize>) {
    if node.is_error() || node.is_missing() {
        found.push(node.start_position().row + 1);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.has_error() || child.is_missing() {
            errors(child, found);
        }
    }
}

fn main() {
    let files: Vec<String> = std::io::stdin().lock().lines().map_while(Result::ok).collect();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into()).expect("grammar");
    let started = Instant::now();
    let (mut bytes, mut bad) = (0, Vec::new());
    for file in &files {
        let Ok(text) = std::fs::read(file) else { continue };
        bytes += text.len();
        let tree = parser.parse(&text, None).expect("tree");
        if tree.root_node().has_error() {
            let mut lines = Vec::new();
            errors(tree.root_node(), &mut lines);
            let source = String::from_utf8_lossy(&text).into_owned();
            let first = lines.first().and_then(|l| source.lines().nth(l - 1)).unwrap_or("").trim().to_string();
            bad.push((file.clone(), lines, first));
        }
    }
    let seconds = started.elapsed().as_secs_f64();
    println!("tree-sitter: {} files, {bytes} bytes, {seconds:.3} s, {} files with errors", files.len(), bad.len());
    for (file, lines, first) in bad.iter().take(12) {
        println!("  {file}:{} ({} places): {}", lines.first().unwrap_or(&0), lines.len(), first.chars().take(140).collect::<String>());
    }
}
