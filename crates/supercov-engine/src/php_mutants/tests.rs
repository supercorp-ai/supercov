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
        let mutants = mutants_of(&file, &source, &classes);
        let described = described(&source, &mutants);
        for (mutant, described) in mutants.iter().zip(described) {
            let line = source[..mutant.at.0]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count()
                + 1;
            listed.push(json!({
                "file": file,
                "line": line,
                "mutator": mutant.mutator,
                "start": mutant.edit.0,
                "end": mutant.edit.1,
                "text": String::from_utf8_lossy(&mutant.text),
                "shown": described.replacement,
            }));
        }
    }
    listed
}

/// The project with every construct the list has a rule for, and the
/// mutants of it that Infection makes too: `scripts/infection-parity.php`
/// says so of `mutants.jsonl`, and why each other one is there.
fn fixture() -> (PathBuf, String) {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-assets/php-mutants");
    let listed = std::fs::read_to_string(assets.join("mutants.jsonl")).unwrap();
    (assets.join("fixture"), listed)
}

#[test]
fn the_fixture_s_mutants_are_those_compared_with_infection() {
    let (root, expected) = fixture();
    let listed = listed_under(&root, &root.join("src"))
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>();
    let expected = expected.lines().collect::<Vec<_>>();
    for (listed, expected) in listed.iter().zip(&expected) {
        assert_eq!(listed, expected);
    }
    assert_eq!(listed.len(), expected.len());
}

/// A mutant is shown with another operator where its rule is one that puts
/// one in the place of another, and under no other rule.
#[test]
fn the_mutants_with_another_operator_are_those_of_the_rules_that_swap_one() {
    let (root, _) = fixture();
    let files = php_files(&root, &root.join("src"));
    let classes = Classes::of(&root, &files);
    let mut swapped = BTreeSet::new();
    for file in &files {
        let source = std::fs::read(root.join(file)).unwrap();
        for mutant in mutants_of(file, &source, &classes) {
            let operator = matches!(mutant.kind, Kind::Operator(..));
            if operator {
                swapped.insert(mutant.mutator);
            }
            assert!(!operator || swaps(mutant.mutator), "{mutant:?}");
        }
    }
    assert_eq!(swapped, BTreeSet::from(SWAPS));
}

/// The mutants of a source, each as it is named and what it makes of it.
fn made(source: &str) -> Vec<String> {
    let nowhere = tempfile::tempdir().unwrap();
    let classes = Classes::of(nowhere.path(), &[]);
    let mutants = mutants_of("a.php", source.as_bytes(), &classes);
    let made = mutants.iter().map(|mutant| {
        let text = String::from_utf8_lossy(&mutant.text);
        let (start, end) = mutant.edit;
        format!(
            "{} {}{text}{}",
            mutant.mutator,
            &source[..start],
            &source[end..]
        )
    });
    made.collect()
}

/// What `yield` is given ends before an `and`, and every place is the file's.
#[test]
fn a_yield_ends_before_a_low_operator() {
    assert_eq!(
        made("<?php function a($b) { $c = yield 'k' => $b and $b; }"),
        [
            "LogicalLowerAnd <?php function a($b) { $c = yield 'k' => $b or $b; }",
            "Yield_ <?php function a($b) { $c = yield 'k' > $b and $b; }",
            "YieldValue <?php function a($b) { $c = yield $b and $b; }",
        ]
    );
}

/// The points a run's manifest names for each of these files.
fn recorded(root: &Path, files: &[String]) -> BTreeMap<String, BTreeSet<String>> {
    let points = |file: &String| {
        let source = std::fs::read(root.join(file)).unwrap();
        let points = build_php_obligations(file, &source).unwrap().manifest;
        let points = points.points.into_iter().map(|point| point.id);
        (file.clone(), points.collect())
    };
    files.iter().map(points).collect()
}

/// Listed after a run, a mutant names the innermost statement and function
/// around it. A file without one is not listed, and one that is another than
/// it was in the run is said to have changed.
#[test]
fn a_run_s_files_are_listed_with_what_is_around_each_mutant() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let write = |file: &str, text: &str| std::fs::write(root.join(file), text).unwrap();
    let source = "<?php\n\nfunction a($b)\n{\n    if ($b) {\n        return static fn ($c) => $c + 1;\n    }\n    b(2);\n}\n";
    write("a.php", source);
    write("calls.php", "<?php\n\na(1);\n");
    write("changed.php", "<?php\n\nfunction b() { return 1; }\n");
    let files = ["a.php", "calls.php", "changed.php"].map(str::to_owned);
    let mut recorded = recorded(root, &files);
    write("changed.php", "<?php\n\n\nfunction b() { return 1; }\n");
    recorded.insert("gone.php".into(), BTreeSet::new());
    let listed = crate::mutant_list::list_from_sources(root, &recorded);
    assert_eq!(listed.changed, ["changed.php", "gone.php"]);
    assert_eq!(listed.mutants.files.keys().collect::<Vec<_>>(), ["a.php"]);
    assert_eq!(
        listed.mutants.sets(),
        BTreeMap::from([(PHP.to_owned(), MUTANT_SET.to_owned())])
    );
    let points = build_php_obligations("a.php", source.as_bytes()).unwrap();
    let line = |id: &Option<String>| {
        let points = &points.manifest.points;
        let point = points.iter().find(|point| Some(&point.id) == id.as_ref());
        point.map(|point| (point.line, point.source.clone()))
    };
    let around = listed.mutants.files["a.php"].iter().map(|mutant| {
        let statement = line(&mutant.statement).unwrap();
        let function = line(&mutant.function).unwrap();
        format!(
            "{}:{} `{}` in {} `{}`, {}",
            mutant.start.0, mutant.start.1, mutant.original, statement.0, statement.1, function.0
        )
    });
    let around = around.collect::<BTreeSet<_>>();
    assert_eq!(
        around.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "5:9 `$b` in 5 `if ($b) {`, 3",
            "6:34 `$c + 1` in 6 `$c + 1`, 6",
            "6:39 `1` in 6 `$c + 1`, 6",
            "6:9 `return static fn ($c) => $c + 1;` in 6 `return static fn ($c) => $c + 1;`, 3",
            "8:5 `b(2);` in 8 `b(2);`, 3",
            "8:7 `2` in 8 `b(2);`, 3",
        ]
    );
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
        eprintln!(
            "{place}: {} mutants in {:?}",
            listed.len(),
            started.elapsed()
        );
        let lines = listed.iter().map(|mutant| format!("{mutant}\n"));
        std::fs::write(list, lines.collect::<String>()).unwrap();
    }
}
