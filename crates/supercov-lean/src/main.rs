//! `supercov-lean translate --out <dir> --root <dir> <files…>`: translate JS/TS files into Lean
//! modules under `<dir>/Generated/`, and print one JSON line per function with the outcome.
//! With `--ir`, each module's deep IR is written beside it as `<dir>/ir/<module>.ir`.
//!
//! `supercov-lean ir <out dir> <file.lean>…`: the deep IR of generated modules, as
//! `<out dir>/<stem>.ir`; `supercov-lean ir --lean <def name> <file.lean>` prints one module's IR
//! as a Lean definition.

mod check;

use std::path::{Path, PathBuf};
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

pub(crate) fn lean_str_lit(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub(crate) fn module_name(rel: &str) -> String {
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
    if args.get(1).map(String::as_str) == Some("check") {
        let mut a = check::CheckArgs {
            repo: PathBuf::from("."),
            base: String::new(),
            head: String::new(),
            records: PathBuf::new(),
            lean: PathBuf::from("lean"),
            inputs_only: false,
            src: "src".into(),
            per_function: 50,
        };
        let mut i = 2;
        while i < args.len() {
            if args[i] == "--inputs-only" {
                a.inputs_only = true;
                i += 1;
                continue;
            }
            let v = args.get(i + 1).cloned().unwrap_or_default();
            match args[i].as_str() {
                "--repo" => a.repo = v.into(),
                "--base" => a.base = v,
                "--head" => a.head = v,
                "--records" => a.records = v.into(),
                "--lean" => a.lean = v.into(),
                "--src" => a.src = v,
                "--per-function" => a.per_function = v.parse().expect("--per-function N"),
                other => panic!("unknown flag {other}"),
            }
            i += 2;
        }
        if let Err(e) = check::run(&a) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("ir") {
        std::process::exit(ir_command(&args[2..]));
    }
    if args.get(1).map(String::as_str) != Some("translate") {
        eprintln!("usage: supercov-lean translate --out <dir> --root <dir> <files…>");
        std::process::exit(2);
    }
    let mut out = None;
    let mut root = None;
    let mut files = vec![];
    // Link the modules into one program (imports bound across them) as Generated/Program.lean.
    let mut link = false;
    // Write each module's deep IR to <out>/ir/.
    let mut ir = false;
    // `--alias <specifier>=<path>`: bind a bare specifier to an input module (a platform shim).
    let mut aliases: Vec<(String, String)> = vec![];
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
            "--link" => {
                link = true;
                i += 1;
            }
            "--ir" => {
                ir = true;
                i += 1;
            }
            "--alias" => {
                let a = args[i + 1].clone();
                let (spec, path) = a.split_once('=').expect("--alias <specifier>=<path>");
                aliases.push((spec.to_string(), path.to_string()));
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
    let ir_dir = Path::new(&out).join("ir");
    if ir {
        std::fs::create_dir_all(&ir_dir).expect("create ir dir");
    }
    let started = Instant::now();
    let mut modules = vec![];
    let mut inputs = vec![];
    // With --link: per module, its functions' program-wide id base and fingerprints.
    let mut hashes = vec![];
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
        if link && report.parse_error.is_none() {
            inputs.push(supercov_lean::LinkInput {
                path: rel.clone(),
                module: name.clone(),
                link: report.link.clone(),
            });
            hashes.push((
                rel.clone(),
                report.init_shape_hash.clone(),
                report.fid_hashes.clone(),
            ));
        }
        // The module's deep IR (part of what translating it costs).
        let ir_bytes = (ir && report.parse_error.is_none())
            .then(|| supercov_lean::deep_ir::module_ir(&name, &report.lean));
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
        match ir_bytes {
            Some(Ok(bytes)) => {
                std::fs::write(ir_dir.join(format!("{name}.ir")), bytes).expect("write ir")
            }
            Some(Err(e)) => eprintln!("{rel}: no IR: {e}"),
            None => {}
        }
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
            "{{\"file\":{},\"module\":{},\"init\":{},\"reason\":{},\"micros\":{}}}",
            json_str(&rel),
            json_str(&name),
            report.init_translated,
            report
                .init_reason
                .as_deref()
                .map(json_str)
                .unwrap_or_else(|| "null".into()),
            micros
        );
    }
    if link {
        // `{"module", "base", "init_shape_hash", "fid_hashes"}`: which function a program-wide id is,
        // and what its generated Lean is (for theorems' dependency hashes).
        let mut base = 0;
        for ((rel, init, fids), input) in hashes.iter().zip(&inputs) {
            let fh: Vec<String> = fids.iter().map(|h| json_str(h)).collect();
            println!(
                "{{\"module\":{},\"base\":{},\"init_shape_hash\":{},\"fid_hashes\":[{}]}}",
                json_str(rel),
                base,
                json_str(init),
                fh.join(",")
            );
            base += input.link.functions;
        }
        let program =
            supercov_lean::link_program_aliased("Program", "Generated", &inputs, &aliases);
        std::fs::write(gen_dir.join("Program.lean"), &program.lean).expect("write program");
        modules.push("Program".to_string());
        eprintln!(
            "linked {} modules: {} imports bound, {} untranslated, {} unresolved",
            inputs.len(),
            program.linked_imports,
            program.external_imports,
            program.unresolved.len()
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

/// `ir <out dir> <file.lean>…` or `ir --lean <def name> <file.lean>`.
fn ir_command(args: &[String]) -> i32 {
    let stem = |f: &str| {
        Path::new(f)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    if args.first().map(String::as_str) == Some("--lean") {
        let [_, def_name, f] = args else {
            eprintln!("usage: supercov-lean ir --lean <def name> <file.lean>");
            return 2;
        };
        let text = std::fs::read_to_string(f).expect("read lean");
        return match supercov_lean::deep_ir::module_lean(def_name, &stem(f), &text) {
            Ok(t) => {
                println!("{t}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    let Some((out, files)) = args.split_first() else {
        eprintln!("usage: supercov-lean ir <out dir> <file.lean>…");
        return 2;
    };
    std::fs::create_dir_all(out).expect("create out dir");
    let started = Instant::now();
    let mut failed = 0;
    for f in files {
        let text = std::fs::read_to_string(f).expect("read lean");
        match supercov_lean::deep_ir::module_ir(&stem(f), &text) {
            Ok(bytes) => std::fs::write(Path::new(out).join(format!("{}.ir", stem(f))), bytes)
                .expect("write ir"),
            Err(e) => {
                eprintln!("{f}: {e}");
                failed += 1;
            }
        }
    }
    eprintln!(
        "deep IR: {} files, {failed} failed, {} ms",
        files.len(),
        started.elapsed().as_millis()
    );
    if failed == 0 { 0 } else { 1 }
}
