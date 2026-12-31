//! Mutation testing of a Python run: mutmut's mutants, and a strong pass
//! that forks each one's tests after the runner collected them. Its stops,
//! timeouts, skipped tests, shards and merged runs, as a pass from nothing
//! decides them.
#![cfg(unix)]
mod common;

use std::collections::BTreeMap;

use common::Project;
use serde_json::Value;

/// Each mutant's strong verdict in the run `mutants test` saved into.
fn verdicts(project: &Project, run: &str) -> BTreeMap<String, String> {
    let saved = serde_json::from_str::<Value>(
        &project.read(&format!(".supercov/runs/{run}/strong-mutation.json")),
    )
    .unwrap();
    saved["mutants"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, verdict)| (id.clone(), verdict["status"].as_str().unwrap().to_owned()))
        .collect()
}

/// A shop whose tests kill some of its mutants and miss others, in two test
/// modules: the second skips two tests, one where it is declared and one by
/// a condition.
fn shop(project: &Project) {
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("shop/__init__.py", "");
    project.write(
        "shop/cart.py",
        "def shipping(total):\n    if total >= 50:\n        return 0\n    return 5\n\n\ndef label(name):\n    return name.strip().upper()\n",
    );
    project.write("tests/__init__.py", "");
    project.write(
        "tests/test_a.py",
        "import unittest\nfrom shop.cart import shipping\n\n\nclass A(unittest.TestCase):\n    def test_free(self):\n        self.assertEqual(shipping(80), 0)\n\n    def test_paid(self):\n        self.assertEqual(shipping(10), 5)\n",
    );
    project.write(
        "tests/test_b.py",
        "import unittest\nfrom shop.cart import label, shipping\n\n\nclass B(unittest.TestCase):\n    def test_label(self):\n        self.assertEqual(label(' a '), 'A')\n\n    @unittest.skip('later')\n    def test_later(self):\n        self.assertEqual(shipping(50), 1)\n\n    @unittest.skipUnless(False, 'needs credentials')\n    def test_credentials(self):\n        self.assertEqual(label('b'), 'x')\n",
    );
    project.git(&["init", "-q"]);
    project.commit("shop");
}

/// A suite measured in two parts, one module each (`python -m unittest
/// tests.test_a`, `tests.test_b`), merged, and its mutants run in two
/// shards: each shard runs under one command that selects both modules,
/// rather than refusing the two commands or running `supercov merge` as its
/// tests; the skipped tests are recorded `skipped`, and none is counted as a
/// test that did not pass; and the verdicts are those of one pass over the
/// whole suite from nothing.
#[test]
fn a_merged_python_run_s_shards_run_under_one_command_selecting_its_parts() {
    let project = Project::empty("strong-python-merged");
    shop(&project);
    let part = |module: &str| {
        project
            .supercov(&["--", "python3", "-m", "unittest", module])
            .succeeds();
        project.latest()
    };
    let first = part("tests.test_a");
    let second = part("tests.test_b");
    // The first query that needs it records what each test ran.
    project
        .supercov(&["runs", &second, "tests", "affected", "--json"])
        .succeeds();
    let executions = serde_json::from_str::<Value>(
        &project.read(&format!(".supercov/runs/{second}/test-executions.json")),
    )
    .unwrap();
    let skipped = executions["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|test| test["skipped"] == Value::Bool(true))
        .map(|test| test["test"]["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(skipped.len(), 2, "{executions}");
    assert!(
        skipped.iter().any(|name| name.ends_with("test_later"))
            && skipped
                .iter()
                .any(|name| name.ends_with("test_credentials")),
        "{skipped:?}"
    );
    project.supercov(&["merge", &first, &second]).succeeds();
    let mut last = Value::Null;
    for shard in ["1/2", "2/2"] {
        let ran = project.supercov(&[
            "runs", "latest", "mutants", "test", "--shard", shard, "--json",
        ]);
        let said = ran.stderr();
        let reply = ran.json();
        assert_eq!(ran.code(), 0, "{reply}\n{said}");
        assert!(!said.contains("do not share one test command"), "{said}");
        assert!(!said.contains("did not pass"), "{said}");
        assert_eq!(reply["summary"]["error"], 0, "{reply}\n{said}");
        last = reply;
    }
    let merged = verdicts(&project, last["run"].as_str().unwrap());
    // One pass over the whole suite, from nothing.
    let whole = Project::empty("strong-python-merged-whole");
    shop(&whole);
    let reply = whole
        .supercov(&[
            "mutants", "--json", "--", "python3", "-m", "unittest", "discover", "-s", "tests",
            "-t", ".",
        ])
        .json();
    let fresh = verdicts(&whole, reply["run"].as_str().unwrap());
    assert_eq!(merged, fresh);
    assert!(fresh.values().any(|status| status == "killed"), "{fresh:?}");
    assert!(
        fresh.values().any(|status| status == "survived"),
        "{fresh:?}"
    );
}

/// A fresh interpreter can exit while it imports a test module. It can
/// also collect a different set of tests. Neither ran the first test.
#[test]
fn python_distinguishes_collection_from_a_crash_in_the_first_test() {
    let project = Project::empty("strong-python-startup");
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("calc/__init__.py", "");
    project.write("tests/__init__.py", "");
    project.write("calc/flags.py", "def load():\n    return 11\n\n\ndef execute():\n    return 22\n\n\ndef collect():\n    return 33\n");
    project.write(
        "tests/test_startup.py",
        r"import os
import unittest
from calc import flags

if flags.load() != 11:
    os._exit(5)
loaded = flags.execute()

if flags.collect() == 33:
    class Checks(unittest.TestCase):
        def test_loaded(self):
            if loaded != 22:
                os._exit(6)
",
    );
    project.git(&["init", "-q"]);
    project.commit("flags");
    let result = project
        .supercov(&[
            "mutants", "--json", "--", "python3", "-m", "unittest", "discover", "-s", "tests",
            "-t", ".",
        ])
        .json();
    assert_eq!(result["summary"]["killed"], 3, "{result}");
    let listing = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let mutants = listing["data"]["mutants"].as_array().unwrap();
    let by_line = |line| {
        let mutant = mutants
            .iter()
            .find(|m| m["span"]["start"][0] == line)
            .unwrap_or_else(|| panic!("no mutant on line {line}: {listing}"));
        &mutant["strong"]
    };
    for (line, why) in [(2, "before it started"), (10, "did not collect")] {
        let verdict = by_line(line);
        assert!(verdict["killedBy"].is_null(), "{verdict}");
        assert_eq!(verdict["tests"], 0, "{verdict}");
        assert!(
            verdict["reason"].as_str().unwrap().contains(why),
            "{verdict}"
        );
    }
    let crash = by_line(6);
    assert_eq!(crash["tests"], 1, "{crash}");
    assert_eq!(crash["killedBy"], "tests.test_startup.Checks.test_loaded");

    // Simulate older answers that blamed a test for a startup exit or
    // for a missing test. Recheck just these on the next pass, once.
    let path = format!(
        ".supercov/runs/{}/strong-mutation.json",
        result["run"].as_str().unwrap()
    );
    let mut old = serde_json::from_str::<Value>(&project.read(&path)).unwrap();
    for (id, verdict) in old["mutants"].as_object_mut().unwrap() {
        if id.starts_with("calc/flags.py:6:") {
            continue;
        }
        verdict["tests"] = 1.into();
        verdict["killedBy"] = crash["killedBy"].clone();
        verdict["reason"] = if id.starts_with("calc/flags.py:2:") {
            "the test process ended before its tests did".into()
        } else {
            Value::Null
        };
    }
    project.write(&path, &old.to_string());
    for ran in [2, 0] {
        let next = project.supercov(&["mutants", "--json"]).json();
        assert_eq!(next["summary"]["ran"], ran, "{next}");
        assert_eq!(next["summary"]["killed"], 3, "{next}");
    }
}

/// A pass told to stop judges nothing from then on. Here the mutant's test
/// stands in for the stop: it marks the pass as stopping (`stopped-at`,
/// beside its results, as Supercov does before it signals the command), and
/// its fork ends at once, as one the stop reached before the pass's own
/// process did. Judged, the fork that ended before its tests did made its
/// mutant `killed`; now it has no verdict from this pass.
#[test]
fn a_python_fork_that_ends_once_the_pass_is_stopping_decides_nothing() {
    let project = Project::empty("strong-python-stopping");
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("calc/__init__.py", "");
    project.write("calc/twice.py", "def twice(n):\n    return n * 2\n");
    project.write("tests/__init__.py", "");
    project.write(
        "tests/test_twice.py",
        "import os\nimport unittest\nfrom calc.twice import twice\n\n\nclass Twice(unittest.TestCase):\n    def test_twice(self):\n        results = os.environ.get('SUPERCOV_STRONG_RESULTS')\n        if twice(2) != 4 and results:\n            with open(os.path.join(os.path.dirname(results), 'stopped-at'), 'w') as stream:\n                stream.write('1')\n            os._exit(1)\n        self.assertEqual(twice(2), 4)\n",
    );
    project.git(&["init", "-q"]);
    project.commit("twice");
    project
        .supercov(&[
            "--", "python3", "-m", "unittest", "discover", "-s", "tests", "-t", ".",
        ])
        .succeeds();
    let ran = project.supercov_with(
        &["runs", "latest", "mutants", "test", "--json"],
        &[("SUPERCOV_STRONG_WORKERS", "1")],
    );
    let listed = project
        .supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"])
        .json();
    let mutants = listed["data"]["mutants"].as_array().unwrap();
    assert!(!mutants.is_empty(), "{listed}");
    for mutant in mutants {
        assert_ne!(
            mutant["strong"]["status"],
            "killed",
            "{mutant}\n{}",
            ran.stderr()
        );
    }
}

/// A mutant's tests that run past their limit beside other forks run again
/// alone, without the mutant first, whose time sets the limit, then with it:
/// a machine busier than when the baseline ran makes no `timeout`. The test
/// here is slow once, the first time it runs with a mutant (it counts its
/// runs beside the pass's results): judged then, the mutant was a `timeout`;
/// run again alone it passes, and the mutant survived.
#[test]
fn a_python_test_past_its_limit_runs_again_alone_before_it_is_a_timeout() {
    let project = Project::empty("strong-python-alone");
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("names/__init__.py", "");
    // No letters: `XX` is the string's only mutant (`lower` and `upper`
    // change nothing).
    project.write("names/tag.py", "def tag():\n    return '1'\n");
    project.write("tests/__init__.py", "");
    project.write(
        "tests/test_tag.py",
        "import os\nimport time\nimport unittest\nfrom names.tag import tag\n\n\nclass Tag(unittest.TestCase):\n    def test_tag(self):\n        results = os.environ.get('SUPERCOV_STRONG_RESULTS')\n        if results:\n            count = os.path.join(os.path.dirname(results), 'tag-runs')\n            runs = len(open(count).read()) if os.path.exists(count) else 0\n            with open(count, 'a') as stream:\n                stream.write('.')\n            # The baseline is the first run, the mutant's the second.\n            if runs == 1:\n                time.sleep(13)\n        self.assertTrue(tag())\n",
    );
    project.git(&["init", "-q"]);
    project.commit("tag");
    project
        .supercov(&[
            "--", "python3", "-m", "unittest", "discover", "-s", "tests", "-t", ".",
        ])
        .succeeds();
    let ran = project.supercov_with(
        &["runs", "latest", "mutants", "test", "--json"],
        &[("SUPERCOV_STRONG_WORKERS", "1")],
    );
    let reply = ran.json();
    let statuses = verdicts(&project, reply["run"].as_str().unwrap());
    assert_eq!(statuses.len(), 1, "{statuses:?}\n{}", ran.stderr());
    assert!(
        statuses.values().all(|status| status == "survived"),
        "{statuses:?}\n{}",
        ran.stderr()
    );
}

/// A test that holds a mutant up runs last from then on: the mutant's other
/// tests run first, and the mutants after it try them first. Both tests here
/// reach every mutant, and the one that waits for ever with any of them is
/// the faster without. Three of the mutants fail the other test: one wait of a
/// second for the first, none for the rest. The fourth passes it, so it waits
/// to its whole limit, beside others and alone, and is a `timeout`.
#[test]
fn a_python_test_that_hangs_with_a_mutant_runs_after_the_others() {
    let project = Project::empty("strong-python-hung");
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("names/__init__.py", "");
    // One mutant each: `XX` for the string.
    let tags = (0..4)
        .map(|at| format!("def tag_{at}():\n    return '1'\n"))
        .collect::<Vec<_>>()
        .join("\n\n");
    project.write("names/tag.py", &tags);
    project.write("tests/__init__.py", "");
    project.write(
        "tests/test_tag.py",
        "import os\nimport time\nimport unittest\nfrom names import tag\n\n\nclass Tag(unittest.TestCase):\n    def test_a_waits(self):\n        if any(tagged() != '1' for tagged in (tag.tag_0, tag.tag_1, tag.tag_2, tag.tag_3)):\n            with open(os.environ['NOTES'], 'a') as stream:\n                stream.write('.')\n            time.sleep(600)\n\n    def test_b_looks(self):\n        time.sleep(0.05)\n        tag.tag_3()\n        self.assertEqual([tag.tag_0(), tag.tag_1(), tag.tag_2()], ['1', '1', '1'])\n",
    );
    project.git(&["init", "-q"]);
    project.commit("tags");
    project
        .supercov(&[
            "--", "python3", "-m", "unittest", "discover", "-s", "tests", "-t", ".",
        ])
        .succeeds();
    let notes = project.root.join(".supercov/notes");
    let ran = project.supercov_with(
        &["runs", "latest", "mutants", "test", "--json"],
        &[
            ("SUPERCOV_STRONG_WORKERS", "1"),
            ("NOTES", notes.to_str().unwrap()),
        ],
    );
    let reply = ran.json();
    let statuses = verdicts(&project, reply["run"].as_str().unwrap());
    let of = |wanted: &str| statuses.values().filter(|s| *s == wanted).count();
    assert_eq!(
        (of("killed"), of("timeout"), statuses.len()),
        (3, 1, 4),
        "{statuses:?}\n{}",
        ran.stderr()
    );
    // The first mutant's wait, and the fourth's two.
    let waits = std::fs::read_to_string(&notes).unwrap().len();
    assert!(waits <= 3, "{waits} waits\n{}", ran.stderr());
}

/// A project whose one test makes, reads and removes a directory of a fixed
/// name in the project, and calls `scale`, which nothing looks at: every
/// mutant of `scale` lives, and one that breaks `save` leaves the directory
/// behind for the next. `first` are more lines of the test's.
fn sharing(label: &str, first: &str) -> Project {
    let project = Project::empty(label);
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("shop/__init__.py", "");
    project.write(
        "shop/store.py",
        "def save(path, text):\n    with open(path, 'w') as stream:\n        stream.write(text)\n    return path\n\n\ndef scale(value):\n    if value > 100:\n        return value * 2\n    return value - 3\n",
    );
    project.write("tests/__init__.py", "");
    project.write("notes.txt", "kept");
    project.write("run.log", "one\n");
    project.write(
        "tests/test_store.py",
        &format!(
            "import os\nimport tempfile\nimport time\nimport unittest\nfrom shop.store import save, scale\n\n\nclass Store(unittest.TestCase):\n    def test_saves(self):\n{first}        with open('run.log', 'a') as log:\n            log.write('two\\n')\n        with open('notes.txt') as notes:\n            self.assertEqual(notes.read(), 'kept')\n        self.assertTrue(os.path.islink('notes.lnk'))\n        os.mkdir('out')\n        os.rename('notes.txt', 'out/notes.txt')\n        os.unlink('notes.lnk')\n        scale(120), scale(10)\n        time.sleep(0.02)\n        self.assertEqual(save('out/a.txt', 'hello'), 'out/a.txt')\n        with open('out/a.txt') as stream:\n            self.assertEqual(stream.read(), 'hello')\n        os.unlink('out/a.txt')\n        os.rename('out/notes.txt', 'notes.txt')\n        os.symlink('notes.txt', 'notes.lnk')\n        os.rmdir('out')\n"
        ),
    );
    std::os::unix::fs::symlink("notes.txt", project.root.join("notes.lnk")).unwrap();
    project.git(&["init", "-q"]);
    project.commit("store");
    project
}

/// Runs the project's mutants, four at a time, and holds each to what the
/// test alone says of it; returns what the pass said.
fn judged_right(project: &Project) -> String {
    let ran = project.supercov_with(
        &[
            "mutants", "--json", "--", "python3", "-m", "unittest", "discover", "-s", "tests",
            "-t", ".",
        ],
        &[("SUPERCOV_STRONG_WORKERS", "4")],
    );
    let said = ran.stderr();
    let statuses = verdicts(project, ran.json()["run"].as_str().unwrap());
    let of = |function: std::ops::Range<usize>| {
        let mut said = statuses
            .iter()
            .filter(|(id, _)| {
                let line = id.split(':').nth(1).unwrap().parse::<usize>().unwrap();
                function.contains(&line)
            })
            .map(|(_, status)| status.as_str())
            .collect::<Vec<_>>();
        said.dedup();
        said
    };
    assert_eq!(of(7..12), ["survived"], "{statuses:?}\n{said}");
    assert!(of(1..5).contains(&"killed"), "{statuses:?}\n{said}");
    said
}

/// Tests that write files of the project run in a copy of it for each
/// worker, whose files are put back after every mutant: beside each other,
/// or after a test that failed and left its files, each found another's and
/// failed, and mutants no test caught were `killed`.
#[test]
fn python_mutants_whose_tests_share_a_file_are_judged_apart() {
    let project = sharing("strong-python-shared", "");
    let said = judged_right(&project);
    assert!(said.contains("mutants run in copies of it"), "{said}");
    assert!(!said.contains("not run the mutants"), "{said}");
    assert!(!project.root.join("out").exists());
    assert_eq!(project.read("notes.txt"), "kept");
}

/// Tests that also share what is no file of the project cannot run at once
/// in copies either, and say so before a mutant is judged: one copy runs the
/// mutants. The test here fails where another of its kind is under way.
#[test]
fn python_mutants_whose_tests_share_more_than_files_run_one_at_a_time() {
    let lock = "        there = os.path.join(tempfile.gettempdir(), 'supercov-shared-NAME')\n        os.mkdir(there)\n        time.sleep(0.5)\n        os.rmdir(there)\n";
    let name = format!("{}", std::process::id());
    let project = sharing("strong-python-beside", &lock.replace("NAME", &name));
    let said = judged_right(&project);
    assert!(said.contains("4 copies at once could not run"), "{said}");
    assert!(!said.contains("1 copy could not run"), "{said}");
}

/// Tests that need what a copy leaves out run in the project, one mutant at
/// a time.
#[test]
fn python_mutants_whose_tests_fail_in_a_copy_run_in_the_project() {
    let project = Project::empty("strong-python-in-place");
    project.write(".gitignore", ".supercov\n__pycache__\n");
    project.write("calc/__init__.py", "");
    project.write("calc/twice.py", "def twice(x):\n    return x * 2\n");
    project.write("tests/__init__.py", "");
    project.write(
        "tests/test_twice.py",
        "import os\nimport unittest\nfrom calc.twice import twice\n\n\nclass Twice(unittest.TestCase):\n    def test_twice(self):\n        self.assertTrue(os.path.isdir('.git'))\n        with open('out.txt', 'w') as stream:\n            stream.write('x')\n        os.unlink('out.txt')\n        self.assertEqual(twice(3), 6)\n",
    );
    project.git(&["init", "-q"]);
    project.commit("twice");
    let ran = project.supercov(&[
        "mutants", "--json", "--", "python3", "-m", "unittest", "discover", "-s", "tests", "-t",
        ".",
    ]);
    let said = ran.stderr();
    let statuses = verdicts(&project, ran.json()["run"].as_str().unwrap());
    assert!(
        statuses.values().all(|status| status == "killed"),
        "{statuses:?}\n{said}"
    );
    assert!(
        said.contains("tests.test_twice.Twice.test_twice fails there"),
        "{said}"
    );
    assert!(said.contains("run one at a time in the project"), "{said}");
}
