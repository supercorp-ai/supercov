//! `supercov-lean-py translate --out <dir> --root <dir>… <files…>`: translate Python files into
//! Lean modules under `<dir>/Generated/` (plus `Generated/Package.lean`, the call table), and
//! print one JSON line per function with the outcome.

use std::path::Path;
use std::time::Instant;

use supercov_lean_py::{Package, dotted_name, lean_module_name, package_file, translate};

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

fn fail(msg: String) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("translate") {
        eprintln!("usage: supercov-lean-py translate --out <dir> --root <dir> <files…>");
        std::process::exit(2);
    }
    let mut out = None;
    let mut roots: Vec<String> = vec![];
    let mut files = vec![];
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out = args.get(i + 1).cloned();
                i += 2;
            }
            "--root" => {
                roots.extend(args.get(i + 1).cloned());
                i += 2;
            }
            f => {
                files.push(f.to_string());
                i += 1;
            }
        }
    }
    let Some(out) = out else {
        fail("--out is required".into())
    };
    if roots.is_empty() {
        roots.push(".".into());
    }
    let gen_dir = Path::new(&out).join("Generated");
    if let Err(e) = std::fs::create_dir_all(&gen_dir) {
        fail(format!("create {}: {e}", gen_dir.display()));
    }
    let rels: Vec<String> = files
        .iter()
        .map(|f| {
            // Relative to the first root that contains it (`--root` may repeat).
            let p = Path::new(f);
            roots
                .iter()
                .find_map(|r| p.strip_prefix(r).ok())
                .unwrap_or(p)
                .to_string_lossy()
                .to_string()
        })
        .collect();
    let mut pkg = Package::default();
    for r in &rels {
        let (dotted, is_pkg) = dotted_name(r);
        pkg.modules.push(dotted);
        pkg.is_package.push(is_pkg);
    }
    let started = Instant::now();
    let mut index = String::new();
    for (i, f) in files.iter().enumerate() {
        let src = std::fs::read_to_string(f).unwrap_or_else(|e| fail(format!("read {f}: {e}")));
        let rel = &rels[i];
        let t = Instant::now();
        let report = translate(rel, &src, &pkg, i);
        let micros = t.elapsed().as_micros();
        if let Some(e) = &report.parse_error {
            println!(
                "{{\"file\":{},\"parse_error\":{}}}",
                json_str(rel),
                json_str(e)
            );
            continue;
        }
        let name = lean_module_name(&pkg.modules[i]);
        if let Err(e) = std::fs::write(gen_dir.join(format!("{name}.lean")), &report.lean) {
            fail(format!("write {name}: {e}"));
        }
        index.push_str(&format!("import Generated.{name}\n"));
        for fr in &report.functions {
            println!(
                "{{\"file\":{},\"fn\":{},\"line\":{},\"lines\":{},\"ok\":{},\"reason\":{}}}",
                json_str(rel),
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
        let unsup: Vec<String> = report.init_unsup.iter().map(|s| json_str(s)).collect();
        println!(
            "{{\"file\":{},\"init_unsup\":[{}],\"micros\":{}}}",
            json_str(rel),
            unsup.join(","),
            micros
        );
    }
    if let Err(e) = std::fs::write(gen_dir.join("Package.lean"), package_file(&pkg)) {
        fail(format!("write package: {e}"));
    }
    index.push_str("import Generated.Package\n");
    if let Err(e) = std::fs::write(Path::new(&out).join("Generated.lean"), index) {
        fail(format!("write index: {e}"));
    }
    eprintln!(
        "translated {} files in {} ms",
        files.len(),
        started.elapsed().as_millis()
    );
}
