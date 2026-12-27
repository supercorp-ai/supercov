//! A PHP command's run, from the command line: what it says, what it refuses,
//! and how it ends when a step of its own fails. The commands here run a
//! script of the project's, with no test framework to install;
//! `scripts/php-coverage-integration.mjs` runs PHPUnit and Pest.
mod common;

use common::{Project, contains_all};

/// A PHP that Supercov measures: the one `SUPERCOV_PHP` names, or else the
/// PATH's. Without one the tests here have nothing to run and pass, unless
/// `SUPERCOV_REQUIRE_PHP` says that there is to be one.
fn php() -> Option<String> {
    let named = std::env::var("SUPERCOV_PHP").unwrap_or_else(|_| "php".to_owned());
    let runs = std::process::Command::new(&named)
        .args(["-r", "exit(PHP_VERSION_ID >= 70400 ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        runs || std::env::var_os("SUPERCOV_REQUIRE_PHP").is_none(),
        "SUPERCOV_REQUIRE_PHP is set, but `{named}` is no PHP 7.4 or later"
    );
    runs.then_some(named)
}

/// A project of one function, and the script that tests it, committed.
fn project(label: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    project.write(
        "composer.json",
        r#"{"autoload": {"files": ["src/w.php"]}, "require-dev": {"phpunit/phpunit": "*"}}"#,
    );
    project.write(
        "src/w.php",
        "<?php\n\nfunction double($n)\n{\n    return $n ? $n * 2 : 0;\n}\n",
    );
    project.write(
        "tests/run.php",
        "<?php\n\nrequire __DIR__ . '/../src/w.php';\n\nexit(double(2) === 4 ? 0 : 1);\n",
    );
    for (file, text) in files {
        project.write(file, text);
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

/// Whether the run made to fail at `place` did: a fault nothing reaches
/// would leave the run to pass for any reason.
fn fired_at(stderr: &str, place: &str) -> bool {
    let mut lines = stderr.lines();
    lines.any(|line| line.contains("test fault at") && line.contains(place))
}

/// What a script reached is the run's: no test framework says which test it
/// was for. What it wrote in the copy is in the project afterwards.
#[test]
fn a_script_s_run_counts_as_a_whole() {
    let Some(php) = php() else {
        return;
    };
    let project = project(
        "php-script",
        &[(
            "tests/report.php",
            "<?php\n\nrequire __DIR__ . '/../src/w.php';\nfile_put_contents('report.txt', double(4));\n",
        )],
    );
    let ran = project.supercov(&["--", &php, "tests/report.php"]);
    contains_all(
        &ran.stderr(),
        &[
            "[supercov] detected PHP; instrumenting 1 source file(s)",
            "[supercov] synced 1 file(s) the command created or changed back to the project: report.txt",
            "[supercov] PHP coverage: 0 test(s) across 1 source file(s)",
            "[supercov] no test could be told apart",
        ],
    );
    ran.succeeds();
    assert_eq!(project.read("report.txt"), "8");
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["Lines      100.00% (2/2)", "Branches   50.00% (1/2)"],
    );
    let gaps = project
        .supercov(&["runs", "latest", "gaps", "--json"])
        .json();
    let gaps = gaps["data"].to_string();
    assert!(gaps.contains("src/w.php"), "{gaps}");
    // No test of a file of its own ran, so there is no assertion to ask about.
    let asked = ["runs", "latest", "assertions", "assess", "--dry-run"];
    let asked = project.supercov(&asked).exits(0);
    assert!(asked.contains(": 0 executed statements"), "{asked}");
}

/// A run measured with its mutants keeps their list, and one measured without
/// has the same made from its sources.
#[test]
fn a_php_run_lists_its_mutants() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-mutants", &[]);
    let listed = [Some("1"), None].map(|asked| {
        let environment = asked.map(|asked| ("SUPERCOV_MUTANTS", asked));
        let command = ["--", &php, "tests/run.php"];
        project
            .supercov_with(&command, environment.as_slice())
            .succeeds();
        let mutants = project.supercov(&["runs", "latest", "mutants", "--json"]);
        let mut mutants = mutants.json();
        mutants["data"].take()
    });
    let text = listed[0].to_string();
    contains_all(&text, &["src/w.php", "Multiplication", "Ternary"]);
    assert_eq!(listed[0]["mutants"], listed[1]["mutants"], "{text}");
}

/// Two runs become one of what either reached, which is up to date for as
/// long as the code is.
#[test]
fn runs_of_two_php_commands_add_up() {
    let Some(php) = php() else {
        return;
    };
    let project = project(
        "php-merged",
        &[(
            "tests/zero.php",
            "<?php\n\nrequire __DIR__ . '/../src/w.php';\n\nexit(double(0) === 0 ? 0 : 1);\n",
        )],
    );
    let runs = ["tests/run.php", "tests/zero.php"].map(|script| {
        project.supercov(&["--", &php, script]).succeeds();
        let summary = project.supercov(&["runs", "latest"]).succeeds();
        contains_all(&summary, &["Branches   50.00% (1/2)"]);
        project.latest()
    });
    project.supercov(&["merge", &runs[0], &runs[1]]).succeeds();
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["command: supercov merge", "Branches   100.00% (2/2)"],
    );
    assert!(!summary.contains("STALE"), "{summary}");
    project.edit("src/w.php", "$n * 2", "2 * $n");
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(&summary, &["[STALE: instrumented source changed]"]);
}

/// The command's exit code is the run's, and what ran in one that failed is
/// no evidence that anything works.
#[test]
fn a_script_that_fails_proves_nothing() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-fails", &[]);
    project.edit("tests/run.php", "=== 4", "=== 5");
    project.supercov(&["--", &php, "tests/run.php"]).exits(1);
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["status: wrapped command exited 1 — coverage below is diagnostic and cannot gate"],
    );
}

/// Each step of a run failing alone, and the command unable to start, ends
/// the run saying so. The next run is clean.
#[cfg(unix)]
#[test]
fn a_php_run_whose_own_step_fails_says_so() {
    let Some(php) = php() else {
        return;
    };
    let command = ["--", php.as_str(), "tests/run.php"];
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#php-project.walk.read-dir",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.write#php-workspace.furnish.write",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "fs.read_dir#workspace.walk-output-files.read-dir@4",
        "spawn",
        "fs.read_dir#php-evidence.read-dir",
        "report-request",
        "fs.create_dir_all#evidence-archive.write-entries.create-dir-all",
        "fs.create_dir_all#lifecycle.publish-run-with-fault.create-dir-all",
        "fs.create_dir_all#php-run.finalize-published-run",
        "copy-release",
    ] {
        let project = project("php-own-step", &[]);
        let ran = project.supercov_with(&command, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = ran.stderr();
        assert_ne!(ran.code(), 0, "{fault}: {said}");
        let place = fault.split(['#', '@']).nth(1).unwrap_or(fault);
        let place = if place.parse::<u32>().is_ok() {
            fault.split('@').next().unwrap()
        } else {
            place
        };
        let place = place.strip_prefix("fs.").unwrap_or(place);
        assert!(fired_at(&said, place), "{fault} at {place}: {said}");
        assert!(!said.contains("panicked at"), "{fault}: {said}");
        project.supercov(&command).succeeds();
    }
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_php_run_refuses_what_it_cannot_use() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-refuses", &[]);
    let outside = Project::empty("php-refuses-outside");
    let outside = format!("src,{}", outside.root.display());
    #[cfg(unix)]
    std::os::unix::fs::symlink("src", project.root.join("linked")).unwrap();
    let cases = [
        ("SUPERCOV_SOURCE_ROOTS", "missing", "missing"),
        ("SUPERCOV_SOURCE_ROOTS", &outside, "outside the project"),
        #[cfg(unix)]
        ("SUPERCOV_SOURCE_ROOTS", "linked", "linked"),
        (
            "SUPERCOV_COMMAND_TIMEOUT_MS",
            "soon",
            "SUPERCOV_COMMAND_TIMEOUT_MS",
        ),
    ];
    for (name, value, named) in cases {
        let ran = project.supercov_with(&["--", &php, "tests/run.php"], &[(name, value)]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{name}={value}: {said}");
        assert!(said.contains(named), "{name}={value}: {said}");
        assert!(!said.contains("panicked at"), "{name}={value}: {said}");
    }
    let runs = project.supercov(&["runs", "--json"]).json();
    assert_eq!(runs["data"]["runs"].as_array().map(Vec::len), Some(0));
}

/// A source that does not parse is named and measured nowhere. Where none
/// does, there is nothing to measure.
#[test]
fn a_php_source_that_does_not_parse_is_named() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-unparsed", &[("src/broken.php", "<?php f(;\n")]);
    let command = ["--", php.as_str(), "tests/run.php"];
    let roots = [("SUPERCOV_SOURCE_ROOTS", "src")];
    let ran = project.supercov_with(&command, &roots);
    let said = ran.stderr();
    ran.succeeds();
    assert!(
        said.contains(
            "[supercov] could not parse src/broken.php: Unexpected token `Semicolon` at line 1, column 9: <?php f(;; it carries no obligations"
        ),
        "{said}"
    );
    project.write("src/w.php", "<?php f(;\n");
    let ran = project.supercov_with(&command, &roots);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(
        said.contains(
            "none of the 2 PHP source file(s) could be parsed, so the run would measure nothing"
        ),
        "{said}"
    );
}

/// A command that runs none of the measured source has nothing to publish.
#[test]
fn a_command_that_runs_no_source_publishes_nothing() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-nothing", &[("tests/none.php", "<?php\n")]);
    let ran = project.supercov(&["--", &php, "tests/none.php"]);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(
        said.contains("it ran none of the source files Supercov measures; no run was published"),
        "{said}"
    );
}

/// A query recomputes what a run was of to judge whether it is current. Where
/// it cannot, the run reads as stale.
#[test]
fn a_php_run_whose_inputs_cannot_be_read_again_is_stale() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-stale", &[]);
    project.supercov(&["--", &php, "tests/run.php"]).succeeds();
    let read = |environment: &[(&str, &str)]| {
        let read = project.supercov_with(&["runs", "latest"], environment);
        format!("{}{}", read.stdout(), read.stderr())
    };
    assert!(!read(&[]).contains("stale run"));
    for (fault, place) in [
        (
            "fs.canonicalize#php-run.current-php-integrity",
            "php-run.current-php-integrity",
        ),
        (
            "fs.read_dir#php-project.walk.read-dir",
            "php-project.walk.read-dir",
        ),
        ("fs.open#integrity.digest-paths", "integrity.digest-paths"),
    ] {
        let said = read(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(said.contains("stale run"), "{fault}: {said}");
    }
    project.edit("src/w.php", "$n * 2", "$n + $n");
    assert!(read(&[]).contains("stale run"));
}

/// A run that leaves branches out answers for lines as a full run does.
#[test]
fn a_php_run_of_lines_leaves_branches_out() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-lines", &[]);
    let line = |metric: &[&str], kind: &str| {
        let command = ["--", php.as_str(), "tests/run.php"];
        project.supercov(&[metric, &command].concat()).succeeds();
        let summary = project.supercov(&["runs", "latest"]).succeeds();
        let mut lines = summary.lines().map(str::trim_start);
        lines
            .find(|line| line.starts_with(kind))
            .unwrap()
            .to_owned()
    };
    let lines = ["--metric", "lines"];
    let branches = ["--metric", "branches"];
    assert_eq!(line(&lines, "Lines "), line(&[], "Lines "));
    assert!(line(&lines, "Branches ").contains("not measured in this run"));
    assert_eq!(line(&branches, "Branches "), line(&[], "Branches "));
}

/// Ctrl-C ends the run as the signal does, and leaves none behind.
#[cfg(unix)]
#[test]
fn ctrl_c_during_a_php_run_publishes_nothing() {
    let Some(php) = php() else {
        return;
    };
    let project = project(
        "php-interrupt",
        &[(
            "tests/wait.php",
            "<?php\n\nrequire __DIR__ . '/../src/w.php';\necho double(4) === 8 ? \"waiting now\\n\" : '';\nflush();\nsleep(60);\n",
        )],
    );
    let mut terminal = common::OnTerminal::start(&project, &["--", &php, "tests/wait.php"]);
    terminal.wait_for("waiting now");
    terminal.press("\u{3}");
    let (code, seen) = terminal.finish();
    assert_eq!(code, 130, "{seen}");
    assert!(
        seen.contains("the test command was interrupted by SIGINT; no run was published"),
        "{seen}"
    );
    let runs = project.supercov(&["runs", "--json"]).json();
    assert_eq!(runs["data"]["runs"].as_array().map(Vec::len), Some(0));
}
