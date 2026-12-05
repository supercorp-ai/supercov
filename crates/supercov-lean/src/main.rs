//! `supercov-lean translate --out <dir> --root <dir> <files…>`: translate JS/TS files into Lean
//! modules under `<dir>/Generated/`, and print one JSON line per function with the outcome.

use std::path::Path;
use std::time::Instant;

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn module_name(rel: &str) -> String {
    let stem = rel
        .trim_end_matches(".ts")
        .trim_end_matches(".mts")
        .trim_end_matches(".js")
        .trim_end_matches(".mjs");
    let mut s = String::from("M_");
    for c in stem.chars() {
        s.push(if c.is_ascii_alphanumeric() { c } else { '_' });
    }
    s
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("translate") {
        eprintln!("usage: supercov-lean translate --out <dir> --root <dir> <files…>");
        std::process::exit(2);
    }
    let mut out = None;
    let mut root = None;
    let mut files = vec![];
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out = Some(args[i + 1].clone());
                i += 2;
            }
            "--root" => {
                root = Some(args[i + 1].clone());
                i += 2;
            }
            f => {
                files.push(f.to_string());
                i += 1;
            }
        }
    }
    let out = out.expect("--out");
    let root = root.unwrap_or_else(|| ".".into());
    let gen_dir = Path::new(&out).join("Generated");
    std::fs::create_dir_all(&gen_dir).expect("create output dir");
    let started = Instant::now();
    let mut modules = vec![];
    for f in &files {
        let src = std::fs::read_to_string(f).expect("read source");
        let rel = Path::new(f)
            .strip_prefix(&root)
            .unwrap_or(Path::new(f))
            .to_string_lossy()
            .to_string();
        let name = module_name(&rel);
        let t = Instant::now();
        let report = supercov_lean::translate(&rel, &src, &name);
        let micros = t.elapsed().as_micros();
        if let Some(e) = &report.parse_error {
            println!(
                "{{\"file\":{},\"parse_error\":{}}}",
                json_str(&rel),
                json_str(e)
            );
            continue;
        }
        std::fs::write(gen_dir.join(format!("{name}.lean")), &report.lean).expect("write lean");
        modules.push(name.clone());
        for fr in &report.functions {
            println!(
                "{{\"file\":{},\"fn\":{},\"line\":{},\"lines\":{},\"ok\":{},\"reason\":{}}}",
                json_str(&rel),
                json_str(&fr.name),
                fr.line,
                fr.lines,
                fr.translated,
                fr.reason
                    .as_deref()
                    .map(json_str)
                    .unwrap_or_else(|| "null".into())
            );
        }
        println!(
            "{{\"file\":{},\"init\":{},\"reason\":{},\"micros\":{}}}",
            json_str(&rel),
            report.init_translated,
            report
                .init_reason
                .as_deref()
                .map(json_str)
                .unwrap_or_else(|| "null".into()),
            micros
        );
    }
    let mut index = String::new();
    for m in &modules {
        index.push_str(&format!("import Generated.{m}\n"));
    }
    std::fs::write(Path::new(&out).join("Generated.lean"), index).expect("write index");
    eprintln!(
        "translated {} files in {} ms",
        files.len(),
        started.elapsed().as_millis()
    );
}
