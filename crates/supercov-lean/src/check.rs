//! `supercov-lean check`: decide what a code change does on recorded real inputs, without tests.
//!
//! The changed files are translated at both revisions; a generated Lean driver runs the old and
//! the new translation of each changed module on every recorded call into it (answering
//! untranslated calls from the recording) and reports, per call, `same`, `changed`, `outside`
//! (the recording cannot answer the new code) or `model` (the old translation disagrees with the
//! recording itself).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::{lean_str_lit, module_name};

pub struct CheckArgs {
    pub repo: PathBuf,
    pub base: String,
    pub head: String,
    pub records: PathBuf,
    pub lean: PathBuf,
    /// The recording was made at another revision than `base`: use it for inputs only.
    pub inputs_only: bool,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn is_source(path: &str) -> bool {
    let p = Path::new(path);
    let ext_ok = matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("ts" | "mts" | "cts" | "js" | "mjs" | "cjs")
    );
    ext_ok
        && !path.ends_with(".d.ts")
        && !path.contains(".test.")
        && !path.contains(".spec.")
        && !path.split('/').any(|seg| {
            seg == "test" || seg == "tests" || seg == "__tests__" || seg == "node_modules"
        })
}

pub fn run(a: &CheckArgs) -> Result<(), String> {
    let started = Instant::now();
    let changed: Vec<String> = git(&a.repo, &["diff", "--name-only", &a.base, &a.head])?
        .lines()
        .filter(|p| is_source(p))
        .map(str::to_string)
        .collect();
    let dir = a.lean.join("CheckGen");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Remove only what an earlier check wrote.
    for entry in std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_string();
        if (name.starts_with("B_") || name.starts_with("H_") || name == "Run.lean")
            && name.ends_with(".lean")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut imports = String::new();
    let mut table = Vec::new();
    let mut translated_functions = (0usize, 0usize);
    for path in &changed {
        let m = module_name(path);
        let mut side = |rev: &str, prefix: &str| -> Option<String> {
            let src = git(&a.repo, &["show", &format!("{rev}:{path}")]).ok()?;
            let name = format!("{prefix}{m}");
            let report = crate::translate(path, &src, &name);
            if report.parse_error.is_some() {
                return None;
            }
            translated_functions.0 += report.functions.iter().filter(|f| f.translated).count();
            translated_functions.1 += report.functions.len();
            std::fs::write(dir.join(format!("{name}.lean")), report.lean).ok()?;
            imports.push_str(&format!("import CheckGen.{name}\n"));
            Some(name)
        };
        let b = side(&a.base, "B_");
        let h = side(&a.head, "H_");
        let fns = |n: &Option<String>| match n {
            Some(n) => format!("some ⟨{n}.init, {n}.dispatch, {n}.exports⟩"),
            None => "none".into(),
        };
        table.push(format!(
            "({}, {}, {})",
            lean_str_lit(path),
            fns(&b),
            fns(&h)
        ));
    }
    let t_translate = started.elapsed();
    let run_lean = format!(
        "import JsLean\n{imports}open Lean JsLean\n\ndef table : List (String × Option ModuleFns × Option ModuleFns) := [\n  {}\n]\n\n{}",
        table.join(",\n  "),
        include_str!("check_main.lean")
    );
    std::fs::write(dir.join("Run.lean"), run_lean).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let build = Command::new("lake")
        .args(["build", "check"])
        .current_dir(&a.lean)
        .output()
        .map_err(|e| e.to_string())?;
    if !build.status.success() {
        return Err(format!(
            "lake build check failed:\n{}",
            String::from_utf8_lossy(&build.stdout)
        ));
    }
    let t_build = t0.elapsed();
    let t1 = Instant::now();
    let out = Command::new(a.lean.join(".lake/build/bin/check"))
        .arg(&a.records)
        .output()
        .map_err(|e| e.to_string())?;
    let t_run = t1.elapsed();
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    println!(
        "changed source files: {}; functions translated {}/{}; translate {} ms, lean build {:.1} s, check {:.2} s",
        changed.len(),
        translated_functions.0,
        translated_functions.1,
        t_translate.as_millis(),
        t_build.as_secs_f64(),
        t_run.as_secs_f64()
    );
    Ok(())
}
