//! `supercov runs <run-id> mutants accept`: writes `supercov.accepted.json`
//! entries with their anchors, so an accepted mutant is found again after
//! lines added above its function move its id.

use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::{discover_runs, select_run};

pub(crate) const HELP: &str = "\
Usage: supercov runs <run-id> mutants accept <mutant>... --reason <why>
       supercov runs <run-id> mutants accept --anchors

Accepts mutants no test can tell apart from the original, in
supercov.accepted.json at the project root: each entry with the mutant's
id, its anchor and the reason. The anchor finds the mutant again after lines
added above its function move its id; an edit inside the function gives it
a new anchor, and the entry is then stale, to judge again. A <mutant> is its
id or its anchor. An entry already there for it takes the new reason.

Options:
  --reason <why>  why no test can tell it apart (needed with mutants)
  --anchors       give each entry that names a mutant of the run by its id
                  the anchor it lacks; nothing else changes
  --json          the answer as JSON
";

const FILE: &str = "supercov.accepted.json";

#[derive(Debug, Default)]
struct Options {
    mutants: Vec<String>,
    reason: Option<String>,
    anchors: bool,
    json: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--anchors" => options.anchors = true,
            "--reason" => {
                let reason = rest
                    .next()
                    .map(|reason| reason.trim())
                    .filter(|reason| !reason.is_empty())
                    .ok_or("--reason needs why no test can tell the mutant apart")?;
                options.reason = Some(reason.to_owned());
            }
            other if other.starts_with("--") => return Err(format!("Unknown option: {other}")),
            mutant => options.mutants.push(mutant.to_owned()),
        }
    }
    match (options.mutants.is_empty(), options.anchors, &options.reason) {
        (true, false, _) => Err("name a mutant to accept, or give --anchors".into()),
        (false, true, _) => Err("--anchors changes no entry's mutants: give it alone".into()),
        (false, false, None) => Err("--reason is needed: say why no test can tell it apart".into()),
        _ => Ok(options),
    }
}

/// `args` is `[<run-id>, "mutants", "accept", ...]`.
pub fn command(args: &[String]) -> ExitCode {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let as_json = args.iter().any(|a| a == "--json");
    let refuse = |message: String| crate::refuse("runs.mutants.accept", as_json, message, HELP);
    let options = match parse(&args[3..]) {
        Ok(options) => options,
        Err(message) => return refuse(message),
    };
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            return refuse(format!("could not resolve the current directory: {error}"));
        }
    };
    let answer = match accept(&root, &args[0], &options) {
        Ok(answer) => answer,
        Err(message) => return refuse(message),
    };
    if options.json {
        println!("{}", serde_json::to_string(&answer).expect("JSON"));
    } else {
        print!("{}", text(&answer));
    }
    ExitCode::SUCCESS
}

/// Writes the entries and says what changed.
fn accept(root: &Path, selector: &str, options: &Options) -> Result<Value, String> {
    let inventory = discover_runs(root).map_err(|e| e.to_string())?;
    let run = select_run(&inventory, Some(selector)).map_err(|e| e.to_string())?;
    let (plan, _) = crate::mutants_test_command::run_plan(root, run)?;
    let anchors = crate::mutants_test_command::anchors_of(root, run, &plan);
    let path = root.join(FILE);
    let mut entries = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Vec<Value>>(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?,
        Err(_) => Vec::new(),
    };
    let mut accepted = Vec::new();
    let mut anchored = Vec::new();
    if options.anchors {
        for entry in &mut entries {
            if entry.get("anchor").is_some() {
                continue;
            }
            if let Some(anchor) = entry["id"].as_str().and_then(|id| anchors.get(id)) {
                entry["anchor"] = json!(anchor);
                anchored.push(entry["id"].clone());
            }
        }
    } else {
        let reason = options.reason.as_deref().expect("parse asks for a reason");
        // Each mutant named, or the names that find none.
        let missing = options
            .mutants
            .iter()
            .filter(|key| {
                let Some(mutant) = plan
                    .mutants
                    .iter()
                    .find(|mutant| &&mutant.id == key || anchors.get(&mutant.id) == Some(key))
                else {
                    return true;
                };
                let anchor = anchors.get(&mutant.id);
                let entry = json!({"id": mutant.id, "anchor": anchor, "reason": reason});
                // The entry already there for it, by its id or its anchor.
                match entries.iter_mut().find(|entry| {
                    entry["id"] == mutant.id.as_str()
                        || anchor.is_some_and(|anchor| entry["anchor"] == anchor.as_str())
                }) {
                    Some(found) => *found = entry,
                    None => entries.push(entry),
                }
                accepted.push(json!({"id": mutant.id, "anchor": anchor}));
                false
            })
            .map(String::as_str)
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(format!(
                "not a mutant of run {}, by its id or its anchor: {}",
                run.id,
                missing.join(", ")
            ));
        }
    }
    let mut written = serde_json::to_string_pretty(&entries).expect("plain data");
    written.push('\n');
    // fault-site: mutants-accept.write
    supercov_engine::fault_fs::write(&path, written)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let unanchored = entries
        .iter()
        .filter(|entry| entry.get("anchor").is_none_or(Value::is_null))
        .map(|entry| entry["id"].clone())
        .collect::<Vec<_>>();
    Ok(json!({
        "file": FILE,
        "run": run.id,
        "accepted": accepted,
        "anchored": anchored,
        "unanchored": unanchored,
    }))
}

fn text(answer: &Value) -> String {
    let count = |key: &str| answer[key].as_array().map_or(0, Vec::len);
    let mut text = String::new();
    if count("accepted") > 0 {
        text.push_str(&format!(
            "accepted {} mutant(s) in {FILE}, each with its anchor\n",
            count("accepted")
        ));
    } else {
        text.push_str(&format!(
            "gave {} entry(ies) of {FILE} their anchor\n",
            count("anchored")
        ));
    }
    if count("unanchored") > 0 {
        text.push_str(&format!(
            "{} entry(ies) still have no anchor: they name no mutant of run {}, so their mutants moved or are gone\n",
            count("unanchored"),
            answer["run"].as_str().unwrap_or_default()
        ));
    }
    text
}
