//! Temporary: writes every mutant of a project behind its switch, compiles
//! that with the command given, and says what the compiler refused.
//! `zz_wide <root> <out> <command…>`
use std::{collections::BTreeMap, fs, path::PathBuf};
use supercov_engine::{
    jvm_project::discover_jvm_files,
    jvm_run::{StrongJvmRequest, run_strong_jvm},
    jvm_strong::{file_mutants, index_of, mutant_id},
};

fn main() {
    let mut args = std::env::args().skip(1);
    let root = fs::canonicalize(args.next().expect("a root")).unwrap();
    let out = PathBuf::from(args.next().expect("a folder"));
    let command = args.collect::<Vec<_>>();
    let files = discover_jvm_files(&root, &command).unwrap();
    let sources = files.sources.iter().map(|(file, _)| file.clone()).collect::<Vec<_>>();
    let index = index_of(&root, &sources);
    let mut mutants = Vec::new();
    let mut known = BTreeMap::new();
    for file in &sources {
        let source = fs::read_to_string(root.join(file)).unwrap();
        match file_mutants(file, &source, &index) {
            Ok(listed) => {
                for (at, mutant) in listed.mutants.iter().enumerate() {
                    let id = mutant_id(file, mutant);
                    known.insert(id.clone(), (file.clone(), mutant.clone()));
                    mutants.push(serde_json::json!({
                        "id": id, "file": file, "index": at, "decided": null,
                        "candidates": [{"test": 0}],
                    }));
                }
            }
            Err(error) => println!("UNREAD {file}: {error}"),
        }
    }
    let total = mutants.len();
    fs::create_dir_all(&out).unwrap();
    let plan = serde_json::json!({
        "tests": [{"name": "wide.None#none", "file": "", "runnable": true}],
        "mutants": mutants,
    });
    fs::write(out.join("plan.json"), plan.to_string()).unwrap();
    let results = out.join("results.jsonl");
    let _ = fs::remove_file(&results);
    let code = run_strong_jvm(
        &StrongJvmRequest {
            root,
            command,
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            plan: out.join("plan.json"),
            results: results.clone(),
        },
        &mut std::io::stderr(),
    );
    let mut statuses = BTreeMap::<String, usize>::new();
    let mut builds = 0;
    for line in fs::read_to_string(&results).unwrap_or_default().lines() {
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        if value["builds"].is_array() {
            builds = value["builds"].as_array().unwrap().len();
        }
        let (Some(id), Some(status)) = (value["id"].as_str(), value["status"].as_str()) else {
            continue;
        };
        *statuses.entry(status.to_owned()).or_default() += 1;
        let (file, mutant) = &known[id];
        println!(
            "REFUSED {status} {file}:{}:{} {:?} {} | {} | {}",
            mutant.start.0,
            mutant.start.1,
            mutant.mutator,
            mutant.descriptor,
            mutant.original.lines().next().unwrap_or_default(),
            value["reason"].as_str().unwrap_or_default(),
        );
    }
    println!("STRONG {total} mutants, {builds} builds, {statuses:?}, exit {code:?}");
}
