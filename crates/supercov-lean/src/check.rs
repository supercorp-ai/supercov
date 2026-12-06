//! `supercov-lean check`: decide what a code change does on recorded real inputs, without tests.
//!
//! Both revisions of the project are translated and linked into one Lean program each. Every
//! recorded call of a module-level function in an affected module (a changed one, or one that
//! imports a changed one, directly or not) runs in the old and the new program, with untranslated
//! calls answered from the recording, and is reported as `same`, `changed`, `outside` (the
//! recording cannot answer the new code) or `model` (the old translation disagrees with the
//! recording itself). Generated modules are named by their content, so files that did not change
//! are shared between revisions and Lean builds only what changed.

use std::collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use supercov_lean::{LinkInput, link_program, resolve_module, translate};

use crate::{lean_str_lit, module_name};

pub struct CheckArgs {
    pub repo: PathBuf,
    pub base: String,
    pub head: String,
    pub records: PathBuf,
    pub lean: PathBuf,
    /// The recording was made at another revision than `base`: use it for inputs only.
    pub inputs_only: bool,
    /// The source directory inside the repository.
    pub src: String,
    /// Distinct recorded calls checked per function (the first ones in the recording).
    pub per_function: usize,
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

/// The translator's own source: a generated module is reused only if it came from the same one.
const TRANSLATOR: &str = include_str!("lib.rs");

struct Revision {
    /// Path → Lean module (content-named) of every translated file.
    modules: BTreeMap<String, String>,
    /// Path → the relative modules it imports.
    imports: BTreeMap<String, Vec<String>>,
    program: String,
    functions: (usize, usize),
}

/// Translate and link every source file of `rev`.
fn revision(a: &CheckArgs, rev: &str, tag: &str, dir: &Path) -> Result<Revision, String> {
    let listing = git(
        &a.repo,
        &["ls-tree", "-r", "--name-only", rev, "--", &a.src],
    )?;
    let paths: Vec<String> = listing
        .lines()
        .filter(|p| is_source(p))
        .map(str::to_string)
        .collect();
    let mut inputs = vec![];
    let mut modules = BTreeMap::new();
    let mut requests = BTreeMap::new();
    let mut functions = (0, 0);
    for path in &paths {
        let src = git(&a.repo, &["show", &format!("{rev}:{path}")])?;
        let mut h = DefaultHasher::new();
        (path, &src, TRANSLATOR).hash(&mut h);
        let name = format!("C{:016x}_{}", h.finish(), module_name(path));
        let report = translate(path, &src, &name);
        if report.parse_error.is_some() {
            continue;
        }
        functions.0 += report.functions.iter().filter(|f| f.translated).count();
        functions.1 += report.functions.len();
        let file = dir.join(format!("{name}.lean"));
        if !file.exists() {
            std::fs::write(&file, &report.lean).map_err(|e| e.to_string())?;
        }
        requests.insert(path.clone(), report.link.requests.clone());
        modules.insert(path.clone(), name.clone());
        inputs.push(LinkInput {
            path: path.clone(),
            module: name,
            link: report.link,
        });
    }
    let mut imports = BTreeMap::new();
    for (path, reqs) in &requests {
        let targets = reqs
            .iter()
            .filter_map(|s| resolve_module(path, s, &paths).map(str::to_string))
            .collect();
        imports.insert(path.clone(), targets);
    }
    let program = format!("P_{tag}");
    let linked = link_program(&program, "CheckGen", &inputs);
    std::fs::write(dir.join(format!("{program}.lean")), linked.lean).map_err(|e| e.to_string())?;
    Ok(Revision {
        modules,
        imports,
        program,
        functions,
    })
}

/// Modules that are `changed` or import one of them, directly or not.
fn affected(rev: &Revision, changed: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = changed.clone();
    loop {
        let before = out.len();
        for (path, targets) in &rev.imports {
            if targets.iter().any(|t| out.contains(t)) {
                out.insert(path.clone());
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

pub fn run(a: &CheckArgs) -> Result<(), String> {
    let started = Instant::now();
    let changed: BTreeSet<String> = git(
        &a.repo,
        &["diff", "--name-only", &a.base, &a.head, "--", &a.src],
    )?
    .lines()
    .filter(|p| is_source(p))
    .map(str::to_string)
    .collect();
    let dir = a.lean.join("CheckGen");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let base = revision(a, &a.base, "base", &dir)?;
    let head = revision(a, &a.head, "head", &dir)?;
    let mut touched = affected(&base, &changed);
    touched.extend(affected(&head, &changed));
    let t_translate = started.elapsed();

    let target = |rev: &Revision, path: &str| -> String {
        match rev.modules.get(path) {
            Some(m) => format!(
                "some {{ dispatch := {p}.progDispatch, value := fun fuel fid => {p}.functionValue fuel {path} fid, functions := {m}.functions }}",
                p = rev.program,
                path = lean_str_lit(path)
            ),
            None => "none".into(),
        }
    };
    let rows: Vec<String> = touched
        .iter()
        .map(|p| {
            format!(
                "({}, {}, {})",
                lean_str_lit(p),
                target(&base, p),
                target(&head, p)
            )
        })
        .collect();
    let run_lean = format!(
        "import JsLean\nimport CheckGen.{}\nimport CheckGen.{}\nopen Lean JsLean\n\ndef table : List (String × Option Target × Option Target) := [\n  {}\n]\n\n{}",
        base.program,
        head.program,
        rows.join(",\n  "),
        include_str!("check_main.lean")
    );
    std::fs::write(dir.join("Run.lean"), run_lean).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let build = Command::new("lake")
        .args(["build", "CheckGen.Run"])
        .current_dir(&a.lean)
        .output()
        .map_err(|e| e.to_string())?;
    if !build.status.success() {
        let log = String::from_utf8_lossy(&build.stdout);
        let errors: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("error"))
            .take(20)
            .collect();
        return Err(format!(
            "lake build CheckGen.Run failed:\n{}",
            errors.join("\n")
        ));
    }
    let t_build = t0.elapsed();
    let t1 = Instant::now();
    // Interpreted, so only `.olean` files are built: compiling every generated module to native
    // code needs far more memory and time than checking takes.
    // Only the records of affected modules, streamed: a whole recording can be gigabytes.
    let relevant = dir.join("records.jsonl");
    let kept = filter_records(&a.records, &touched, &relevant, a.per_function)?;
    let mut cmd = Command::new("lake");
    cmd.args(["env", "lean", "--run", "CheckGen/Run.lean"])
        .current_dir(&a.lean);
    cmd.arg(std::fs::canonicalize(&relevant).map_err(|e| e.to_string())?);
    if a.inputs_only {
        cmd.arg("--inputs-only");
    }
    // Progress and slow calls go straight to our stderr while the check runs.
    cmd.stderr(std::process::Stdio::inherit());
    let out = cmd.output().map_err(|e| e.to_string())?;
    let t_run = t1.elapsed();
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    println!(
        "changed source files: {}; affected modules: {}; records kept {}; functions translated {}/{} (head); translate {} ms, lean build {:.1} s, check {:.2} s",
        changed.len(),
        touched.len(),
        kept,
        head.functions.0,
        head.functions.1,
        t_translate.as_millis(),
        t_build.as_secs_f64(),
        t_run.as_secs_f64()
    );
    Ok(())
}

/// The `"file"` of a capture record, read without parsing the whole line (it is the second key).
fn record_file(line: &str) -> Option<&str> {
    let after = &line[line.find("\"file\"")? + 6..];
    let after = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(&after[..after.find('"')?])
}

/// The `"fn"` of a capture record, read the same way.
fn record_fn(line: &str) -> Option<&str> {
    let after = &line[line.find("\"fn\"")? + 4..];
    let after = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(&after[..after.find('"')?])
}

/// The record without its `"test"` attribution, for telling repeated calls apart.
fn call_key(line: &str) -> u64 {
    let mut h = DefaultHasher::new();
    match test_field(line) {
        Some((start, end)) => (&line[..start], &line[end..]).hash(&mut h),
        None => line.hash(&mut h),
    }
    h.finish()
}

/// The byte range of the `"test": <value>` field (a string or null), when there is one.
fn test_field(line: &str) -> Option<(usize, usize)> {
    let start = line.find("\"test\"")?;
    let after = &line[start + 6..];
    let colon = after.find(':')?;
    let value = after[colon + 1..].trim_start();
    let value_at = line.len() - value.len();
    let len = if let Some(body) = value.strip_prefix('"') {
        let mut escaped = false;
        let close = body.char_indices().find(|&(_, c)| {
            let done = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            done
        })?;
        close.0 + 2
    } else {
        value.find([',', '}'])?
    };
    Some((start, value_at + len))
}

/// Copy the records of `files` from `from` to `to`, a line at a time: each distinct call once
/// (tests repeat calls), at most `per_function` per function. Returns how many were kept.
fn filter_records(
    from: &Path,
    files: &BTreeSet<String>,
    to: &Path,
    per_function: usize,
) -> Result<usize, String> {
    use std::collections::{HashMap, HashSet};
    use std::io::{BufRead, BufReader, BufWriter, Write};
    let input = BufReader::new(std::fs::File::open(from).map_err(|e| e.to_string())?);
    let mut out = BufWriter::new(std::fs::File::create(to).map_err(|e| e.to_string())?);
    let mut seen: HashSet<u64> = HashSet::new();
    let mut per_fn: HashMap<(String, String), usize> = HashMap::new();
    let mut kept = 0;
    for line in input.split(b'\n') {
        let line = line.map_err(|e| e.to_string())?;
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        if text.contains("\"kind\":\"environment\"") || text.contains("\"kind\": \"environment\"") {
            out.write_all(&line)
                .and_then(|_| out.write_all(b"\n"))
                .map_err(|e| e.to_string())?;
            continue;
        }
        let Some(file) = record_file(text).filter(|f| files.contains(*f)) else {
            continue;
        };
        let key = (file.to_string(), record_fn(text).unwrap_or("").to_string());
        let n = per_fn.entry(key).or_insert(0);
        if *n >= per_function || !seen.insert(call_key(text)) {
            continue;
        }
        *n += 1;
        out.write_all(&line)
            .and_then(|_| out.write_all(b"\n"))
            .map_err(|e| e.to_string())?;
        kept += 1;
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::{call_key, record_file, record_fn};

    #[test]
    fn repeated_calls_from_different_tests_are_one_call() {
        let a = r#"{"v":1,"file":"src/a.ts","fn":"f","test":"t1","args":[1]}"#;
        let b = r#"{"v":1,"file":"src/a.ts","fn":"f","test":"t \"2\"","args":[1]}"#;
        let c = r#"{"v": 1, "file": "src/a.ts", "fn": "f", "test": null, "args": [2]}"#;
        assert_eq!(call_key(a), call_key(b));
        assert_ne!(call_key(a), call_key(c));
        assert_eq!(record_file(c), Some("src/a.ts"));
        assert_eq!(record_fn(a), Some("f"));
    }
}
