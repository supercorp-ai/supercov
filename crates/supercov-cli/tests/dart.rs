//! A Dart command's run, from the command line: what it says, what it refuses,
//! and how it ends when a step of its own fails. The commands here run a
//! program of the project's, with no package to download;
//! `scripts/dart-coverage-integration.mjs` runs `dart test` and `flutter test`.
mod common;

use common::{Project, contains_all};

/// Whether there is a Dart on the PATH. Without one the tests here have
/// nothing to run and pass, unless `SUPERCOV_REQUIRE_DART` says that there is
/// to be one.
fn dart() -> bool {
    let runs = std::process::Command::new("dart")
        .arg("--version")
        .output()
        .is_ok_and(|version| version.status.success());
    assert!(
        runs || std::env::var_os("SUPERCOV_REQUIRE_DART").is_none(),
        "SUPERCOV_REQUIRE_DART is set, but there is no `dart` on the PATH"
    );
    runs
}

/// A package of one function, and the program that tests it, committed.
fn project(label: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    project.write("pubspec.yaml", "name: w\n\nenvironment:\n  sdk: ^3.0.0\n");
    project.write(
        "lib/w.dart",
        "int twice(int n) {\n  return n > 0 ? n * 2 : 0;\n}\n",
    );
    project.write(
        "tool/check.dart",
        "import 'dart:io';\nimport '../lib/w.dart';\n\nvoid main() => exit(twice(2) == 4 ? 0 : 1);\n",
    );
    for (file, text) in files {
        project.write(file, text);
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

const CHECK: [&str; 3] = ["--", "dart", "tool/check.dart"];

/// Whether the run made to fail at `place` did: a fault nothing reaches
/// would leave the run to pass for any reason.
fn fired_at(stderr: &str, place: &str) -> bool {
    let mut lines = stderr.lines();
    lines.any(|line| line.contains("test fault at") && line.contains(place))
}

/// What a program reached is the run's: nothing says which test it was for.
/// What it wrote in the copy is in the project afterwards.
#[test]
fn a_program_s_run_counts_as_a_whole() {
    if !dart() {
        return;
    }
    let project = project(
        "dart-program",
        &[(
            "tool/report.dart",
            "import 'dart:io';\nimport '../lib/w.dart';\n\nvoid main() => File('report.txt').writeAsStringSync('${twice(4)}');\n",
        )],
    );
    let ran = project.supercov(&["--", "dart", "tool/report.dart"]);
    contains_all(
        &ran.stderr(),
        &[
            "[supercov] the project's packages are not resolved, so the command does it in the copy, in each run; `dart pub get` in the project does it once",
            "[supercov] detected Dart; instrumenting 1 source file(s)",
            "[supercov] synced 1 file(s) the command created or changed back to the project: report.txt",
            "[supercov] Dart coverage: 0 test(s) across 1 source file(s)",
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
    assert!(gaps.contains("lib/w.dart"), "{gaps}");
    let assessed = project.supercov(&["runs", "latest", "assertions", "assess"]);
    assert!(
        assessed
            .stderr()
            .contains("assertions are not assessed for Dart yet"),
        "{}",
        assessed.stderr()
    );
    assessed.exits(2);
}

/// Two runs become one of what either reached, which is up to date for as
/// long as the code is.
#[test]
fn runs_of_two_dart_commands_add_up() {
    if !dart() {
        return;
    }
    let project = project(
        "dart-merged",
        &[(
            "tool/zero.dart",
            "import 'dart:io';\nimport '../lib/w.dart';\n\nvoid main() => exit(twice(0));\n",
        )],
    );
    let runs = ["tool/check.dart", "tool/zero.dart"].map(|program| {
        project.supercov(&["--", "dart", program]).succeeds();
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
    project.edit("lib/w.dart", "n * 2", "2 * n");
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(&summary, &["[STALE: instrumented source changed]"]);
}

/// The command's exit code is the run's, and what ran in one that failed is
/// no evidence that anything works.
#[test]
fn a_program_that_fails_proves_nothing() {
    if !dart() {
        return;
    }
    let project = project("dart-fails", &[]);
    project.edit("tool/check.dart", "== 4", "== 5");
    project.supercov(&CHECK).exits(1);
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
fn a_dart_run_whose_own_step_fails_says_so() {
    if !dart() {
        return;
    }
    let project = project("dart-own-step", &[]);
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#dart-project.walk.read-dir",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_to_string#dart-project.prepare.read",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.create_dir_all#dart-workspace.furnish.create-dir-all",
        "fs.write#dart-workspace.furnish.write",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "fs.read_dir#workspace.walk-output-files.read-dir@4",
        "spawn",
        "fs.read_dir#dart-evidence.read-dir",
        "report-request",
        "fs.create_dir_all#evidence-archive.write-entries.create-dir-all",
        "fs.create_dir_all#lifecycle.publish-run-with-fault.create-dir-all",
        "fs.create_dir_all#dart-run.finalize-published-run",
        "copy-release",
        // The run before this one left a copy.
        "fs.rename#dart-run.remove-last",
    ] {
        let ran = project.supercov_with(&CHECK, &[("SUPERCOV_TEST_FAULT", fault)]);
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
        project.supercov(&CHECK).succeeds();
    }
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_dart_run_refuses_what_it_cannot_use() {
    if !dart() {
        return;
    }
    let project = project("dart-refuses", &[]);
    let outside = Project::empty("dart-refuses-outside");
    let outside = format!("lib,{}", outside.root.display());
    #[cfg(unix)]
    std::os::unix::fs::symlink("lib", project.root.join("linked")).unwrap();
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
        let ran = project.supercov_with(&CHECK, &[(name, value)]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{name}={value}: {said}");
        assert!(said.contains(named), "{name}={value}: {said}");
        assert!(!said.contains("panicked at"), "{name}={value}: {said}");
    }
    let runs = project.supercov(&["runs", "--json"]).json();
    assert_eq!(runs["data"]["runs"].as_array().map(Vec::len), Some(0));
}

/// A source that does not parse, or is of a Dart without null safety, is named
/// and measured nowhere. Where there is no other, there is nothing to measure.
#[test]
fn a_dart_source_that_cannot_be_measured_is_named() {
    if !dart() {
        return;
    }
    let project = project("dart-unparsed", &[("lib/broken.dart", "f(;\n")]);
    let ran = project.supercov(&CHECK);
    let said = ran.stderr();
    ran.succeeds();
    assert!(
        said.contains(
            "[supercov] could not measure lib/broken.dart: missing syntax at line 1, column 3: f(;"
        ),
        "{said}"
    );
    project.write("lib/w.dart", "// @dart=2.9\nint twice(int n) => n * 2;\n");
    let ran = project.supercov(&CHECK);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    contains_all(
        &said,
        &[
            "[supercov] could not measure lib/w.dart: ",
            "none of the 2 Dart source file(s) could be read, so the run would measure nothing",
        ],
    );
}

/// A command that runs none of the measured source has nothing to publish.
#[test]
fn a_dart_command_that_runs_no_source_publishes_nothing() {
    if !dart() {
        return;
    }
    let project = project("dart-nothing", &[("tool/none.dart", "void main() {}\n")]);
    let ran = project.supercov(&["--", "dart", "tool/none.dart"]);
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
fn a_dart_run_whose_inputs_cannot_be_read_again_is_stale() {
    if !dart() {
        return;
    }
    let project = project("dart-stale", &[]);
    project.supercov(&CHECK).succeeds();
    let read = |environment: &[(&str, &str)]| {
        let read = project.supercov_with(&["runs", "latest"], environment);
        format!("{}{}", read.stdout(), read.stderr())
    };
    assert!(!read(&[]).contains("stale run"));
    for (fault, place) in [
        (
            "fs.canonicalize#dart-run.current-dart-integrity",
            "dart-run.current-dart-integrity",
        ),
        (
            "fs.read_dir#dart-project.walk.read-dir",
            "dart-project.walk.read-dir",
        ),
        ("fs.open#integrity.digest-paths", "integrity.digest-paths"),
    ] {
        let said = read(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(said.contains("stale run"), "{fault}: {said}");
    }
    project.edit("lib/w.dart", "n * 2", "n + n");
    assert!(read(&[]).contains("stale run"));
}

/// A run that leaves branches out answers for lines as a full run does.
#[test]
fn a_dart_run_of_lines_leaves_branches_out() {
    if !dart() {
        return;
    }
    let project = project("dart-lines", &[]);
    let line = |metric: &[&str], kind: &str| {
        project.supercov(&[metric, &CHECK].concat()).succeeds();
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
fn ctrl_c_during_a_dart_run_publishes_nothing() {
    if !dart() {
        return;
    }
    let project = project(
        "dart-interrupt",
        &[(
            "tool/wait.dart",
            "import '../lib/w.dart';\n\nFuture<void> main() async {\n  if (twice(4) == 8) print('waiting now');\n  await Future<void>.delayed(const Duration(minutes: 1));\n}\n",
        )],
    );
    let mut terminal = common::OnTerminal::start(&project, &["--", "dart", "tool/wait.dart"]);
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
