//! `supercov runs <run> values`: the calls a run made with
//! `--capture-values`, one JSON object per line.

use std::{io::Write, process::ExitCode};
use supercov_engine::run_store::{discover_runs, select_run};

const HELP: &str = "Usage: supercov runs <run> values [--file <path>] [--fn <name>] [--test <id>]\n\nPrint the function calls a run measured with --capture-values recorded, as JSON lines:\nfirst each environment the test processes ran with ({\"kind\":\"environment\",\"env\":n,\"values\":{...}}),\nthen one object per call, naming its environment by \"env\", with its file, function, line, export, test, this, arguments,\nresult or thrown value, and the calls it made outside the measured code (effects).\n--file keeps one project-relative file's calls, --fn one function's (its name or the\nname it is exported as), --test one test's.\n";

pub fn command(args: &[String]) -> ExitCode {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let mut file = None;
    let mut function = None;
    let mut test = None;
    let mut flags = args[2..].iter();
    while let Some(flag) = flags.next() {
        let slot = match flag.as_str() {
            "--file" => &mut file,
            "--fn" => &mut function,
            "--test" => &mut test,
            other => {
                eprintln!(
                    "[supercov] Unexpected argument: {other}. Try supercov runs <run> values --help."
                );
                return ExitCode::from(2);
            }
        };
        let Some(value) = flags.next() else {
            eprintln!("[supercov] {flag} requires a value");
            return ExitCode::from(2);
        };
        if slot.replace(value.clone()).is_some() {
            eprintln!("[supercov] Duplicate option: {flag}");
            return ExitCode::from(2);
        }
    }
    let result = (|| -> Result<Option<Vec<String>>, String> {
        let root = std::env::current_dir().map_err(|e| e.to_string())?;
        let runs = discover_runs(&root).map_err(|e| e.to_string())?;
        let run = select_run(&runs, Some(&args[0])).map_err(|e| e.to_string())?;
        supercov_engine::js_value_capture::recorded_values(&run.evidence_path)
    })();
    let lines = match result {
        Ok(Some(lines)) => lines,
        Ok(None) => {
            eprintln!(
                "[supercov] This run recorded no values. Measure with: npx supercov --capture-values -- <test command>"
            );
            return ExitCode::from(1);
        }
        Err(message) => {
            eprintln!("[supercov] {message}");
            return ExitCode::from(2);
        }
    };
    let file = file.map(|file| file.trim_start_matches("./").to_owned());
    let mut stdout = std::io::stdout().lock();
    for line in lines {
        // The environments the records name are printed whatever is kept.
        let environment = line.starts_with("{\"v\":1,\"kind\":\"environment\"");
        if !environment && (file.is_some() || function.is_some() || test.is_some()) {
            let Ok(record) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if file.as_deref().is_some_and(|file| record["file"] != file)
                || function
                    .as_deref()
                    .is_some_and(|name| record["fn"] != name && record["export"] != name)
                || test.as_deref().is_some_and(|test| record["test"] != test)
            {
                continue;
            }
        }
        if writeln!(stdout, "{line}").is_err() {
            // The reader went away (`| head`): what it took is what it wanted.
            return ExitCode::SUCCESS;
        }
    }
    ExitCode::SUCCESS
}
