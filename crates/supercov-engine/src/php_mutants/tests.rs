use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::classes::Classes;
use super::*;

/// The PHP files under `directory`, as paths from `root`, sorted.
fn php_files(root: &Path, directory: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut directories = vec![directory.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|extension| extension == "php") {
                let path = path.strip_prefix(root).unwrap().to_string_lossy();
                files.push(path.replace('\\', "/"));
            }
        }
    }
    files.sort();
    files
}

/// Every mutant of the PHP files under `directory`, as
/// `scripts/infection-parity.php` reads them: which bytes of a file each
/// replaces with what.
fn listed_under(root: &Path, directory: &Path) -> Vec<Value> {
    let files = php_files(root, directory);
    let classes = Classes::of(root, &files);
    let mut listed = Vec::new();
    for file in files {
        let source = std::fs::read(root.join(&file)).unwrap();
        if build_php_obligations(&file, &source).is_err() || std::str::from_utf8(&source).is_err() {
            continue;
        }
        for mutant in mutants_of(&file, &source, &classes) {
            let line = source[..mutant.at.0].iter().filter(|byte| **byte == b'\n').count() + 1;
            listed.push(json!({
                "file": file,
                "line": line,
                "mutator": mutant.mutator,
                "start": mutant.edit.0,
                "end": mutant.edit.1,
                "text": String::from_utf8_lossy(&mutant.text),
            }));
        }
    }
    listed
}

/// `SUPERCOV_INFECTION_PARITY=<project>:<directory>=<list>[,...]`: writes the
/// mutants of the PHP files in a project's directory, one to a line, for
/// `scripts/infection-parity.php` to compare with Infection's own.
#[test]
#[ignore = "writes the mutants of the projects SUPERCOV_INFECTION_PARITY names"]
fn the_mutants_of_named_projects() {
    // A run of every test, ignored ones too, names none.
    let Ok(named) = std::env::var("SUPERCOV_INFECTION_PARITY") else {
        return;
    };
    for each in named.split(',') {
        let (place, list) = each.split_once('=').unwrap();
        let (project, directory) = place.split_once(':').unwrap();
        let project = PathBuf::from(project);
        let started = std::time::Instant::now();
        let listed = listed_under(&project, &project.join(directory));
        eprintln!("{place}: {} mutants in {:?}", listed.len(), started.elapsed());
        let lines = listed.iter().map(|mutant| format!("{mutant}\n"));
        std::fs::write(list, lines.collect::<String>()).unwrap();
    }
}
