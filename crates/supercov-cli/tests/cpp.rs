//! A C or C++ command's run, from the command line: what it says, what it
//! refuses, and how it ends when a step of its own fails. The tests here are
//! programs that `make` or `ctest` runs, with no framework to install;
//! `scripts/cpp-coverage-integration.mjs` runs GoogleTest and the others.
#![cfg(unix)]
mod common;

use common::{Project, contains_all};

/// Whether this machine has what `tools` names, each asked its version.
/// Without one the tests that need it have nothing to run and pass, unless
/// `SUPERCOV_REQUIRE_CPP` says that there is to be one.
fn has(tools: &[&str]) -> bool {
    tools.iter().all(|tool| {
        let runs = std::process::Command::new(tool)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(
            runs || std::env::var_os("SUPERCOV_REQUIRE_CPP").is_none(),
            "SUPERCOV_REQUIRE_CPP is set, but there is no {tool}"
        );
        runs
    })
}

const MAKE: [&str; 2] = ["make", "cc"];
const CMAKE: [&str; 4] = ["cmake", "ctest", "make", "cc"];

/// A project of one function in C, the program that tests it, and a makefile
/// that builds and runs that, committed.
fn project(label: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    project.write(
        "Makefile",
        "w_test: tests/w_test.c src/w.c\n\t$(CC) -o $@ $^\n\ntest: w_test\n\t./w_test\n\n.PHONY: test\n",
    );
    project.write(
        "src/w.c",
        "int doubled(int n)\n{\n    return n ? n * 2 : 0;\n}\n",
    );
    project.write(
        "tests/w_test.c",
        "int doubled(int n);\n\nint main(int count, char **words)\n{\n    (void)words;\n    return doubled(count) == 2 ? 0 : 1;\n}\n",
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

/// Changes a file as somebody would: `make` may tell times by the second, and
/// takes one changed in the second it was built in as built.
fn edit_later(project: &Project, file: &str, from: &str, to: &str) {
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    project.edit(file, from, to);
}

/// A program is a test, and what the makefile built stays in the copy.
#[test]
fn a_program_of_a_makefile_is_a_test() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-make", &[]);
    let ran = project.supercov(&["--", "make", "test"]);
    contains_all(
        &ran.stderr(),
        &[
            "[supercov] detected C or C++; instrumenting 1 source file(s)",
            "1 file(s) stayed in the isolated workspace",
            "[supercov] C and C++ coverage: 1 test(s) across 1 source file(s)",
        ],
    );
    ran.succeeds();
    assert!(!project.root.join("w_test").exists());
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["Lines      100.00% (2/2)", "Branches   50.00% (1/2)"],
    );
    let assessed = project.supercov(&["runs", "latest", "assertions", "assess"]);
    assert!(
        assessed
            .stderr()
            .contains("assertions are not assessed for C and C++ yet"),
        "{}",
        assessed.stderr()
    );
    assessed.exits(2);
}

/// `supercov test` runs `ctest` where CMake is told of tests, in the directory
/// it built in or the usual one, and a makefile's own target elsewhere.
#[test]
fn supercov_test_finds_the_tests_of_a_build() {
    let project = project("cpp-found", &[]);
    let plan = || {
        let ran = project.supercov(&["test", "--plan"]);
        format!("{}{}", ran.stdout(), ran.stderr())
    };
    let is = |command: &str| {
        let said = plan();
        assert!(said.contains(command), "{command}: {said}");
    };
    is("make test");
    project.edit("Makefile", "\ntest:", "\ncheck:");
    is("make check");
    project.write("CMakeLists.txt", "project(w C)\nenable_testing()\n");
    is("ctest --test-dir build");
    project.write("out/debug/CMakeCache.txt", "");
    is("ctest --test-dir out/debug");
    project.write("out/release/CMakeCache.txt", "");
    is("out/debug, out/release");
    project.write("build/CMakeCache.txt", "");
    is("ctest --test-dir build");
}

/// Two runs become one of what either reached, which is up to date for as
/// long as the code is.
#[test]
fn runs_of_two_programs_add_up() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-merged",
        &[
            (
                "Makefile",
                "w_test: tests/w_test.c src/w.c\n\t$(CC) -o $@ $^\none: w_test\n\t./w_test\nzero: tests/zero_test.c src/w.c\n\t$(CC) -o zero_test $^\n\t./zero_test\n",
            ),
            (
                "tests/zero_test.c",
                "int doubled(int n);\nint main(void) { return doubled(0); }\n",
            ),
        ],
    );
    let runs = ["one", "zero"].map(|target| {
        project.supercov(&["--", "make", target]).succeeds();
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
    project.edit("src/w.c", "n * 2", "2 * n");
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(&summary, &["[STALE: instrumented source changed]"]);
}

/// The command's exit code is the run's, and what ran in one that failed is
/// no evidence that anything works. A project that does not build is told by
/// its own compiler, and there is no run of it.
#[test]
fn a_program_that_fails_proves_nothing() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-fails", &[]);
    project.edit("tests/w_test.c", "== 2", "== 3");
    project.supercov(&["--", "make", "test"]).exits(2);
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &[
            "status: wrapped command exited 2 — coverage below is diagnostic and cannot gate",
            "Failed      1",
        ],
    );
    edit_later(&project, "src/w.c", "return n ?", "return m ?");
    let ran = project.supercov(&["--", "make", "test"]);
    let said = format!("{}{}", ran.stdout(), ran.stderr());
    assert_eq!(ran.code(), 1, "{said}");
    contains_all(
        &said,
        &[
            "src/w.c:3:12: error:",
            "`make test` exited 2 before any program with Supercov's probes ran",
        ],
    );
}

/// A build of CMake's that fails in the copy has no tests to run.
#[test]
fn a_build_that_fails_runs_no_tests() {
    if !has(&CMAKE) {
        return;
    }
    let project = project(
        "cpp-cmake",
        &[
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.16)\nproject(w C)\nenable_testing()\nadd_executable(w_test tests/w_test.c src/w.c)\nadd_test(NAME w COMMAND w_test)\n",
            ),
            (".gitignore", "build/\n.supercov/\n"),
        ],
    );
    // Not even configured yet: Supercov does that in the copy.
    let command = ["--", "ctest", "--test-dir", "build"];
    let ran = project.supercov(&command);
    assert!(
        ran.stderr().contains("C and C++ coverage: 1 test(s)"),
        "{}",
        ran.stderr()
    );
    ran.succeeds();
    assert!(!project.root.join("build").exists());
    // Changed and built again, from where the last run left it.
    edit_later(&project, "src/w.c", "n * 2", "2 * n");
    project.supercov(&command).succeeds();
    edit_later(&project, "src/w.c", "return n ?", "return m ?");
    let ran = project.supercov(&command);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(
        said.contains("the project does not build in Supercov's copy of it"),
        "{said}"
    );
}

/// Each step of a run failing alone, and the command unable to start, ends
/// the run saying so. The next run is clean.
#[test]
fn a_cpp_run_whose_own_step_fails_says_so() {
    if !has(&MAKE) {
        return;
    }
    let command = ["--", "make", "test"];
    for fault in [
        "fs.canonicalize#cpp-run.canonicalize",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#cpp-project.walk.read-dir",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.create_dir_all#cpp-run.evidence",
        "fs.read#cpp-project.prepare.read",
        "fs.create_dir_all#cpp-compiler.make-tools",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "fs.read_dir#workspace.walk-output-files.read-dir@4",
        "spawn",
        "fs.read_dir#cpp-evidence.read-dir",
        "fs.read#cpp-evidence.read-log",
        "fs.read#cpp-evidence.read-memory",
        "report-request",
        "fs.create_dir_all#evidence-archive.write-entries.create-dir-all",
        "fs.create_dir_all#lifecycle.publish-run-with-fault.create-dir-all",
        "fs.create_dir_all#cpp-run.finalize-published-run",
        "copy-release",
    ] {
        let project = project("cpp-own-step", &[]);
        let ran = project.supercov_with(&command, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = ran.stderr();
        assert_ne!(ran.code(), 0, "{fault}: {said}");
        let place = fault.split(['#', '@']).nth(1).unwrap_or(fault);
        assert!(fired_at(&said, place), "{fault} at {place}: {said}");
        assert!(!said.contains("panicked at"), "{fault}: {said}");
        project.supercov(&command).succeeds();
    }
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_cpp_run_refuses_what_it_cannot_use() {
    let project = project("cpp-refuses", &[]);
    let outside = Project::empty("cpp-refuses-outside");
    let outside = format!("src,{}", outside.root.display());
    std::os::unix::fs::symlink("src", project.root.join("linked")).unwrap();
    for (name, value, named) in [
        ("SUPERCOV_SOURCE_ROOTS", "missing", "missing"),
        ("SUPERCOV_SOURCE_ROOTS", &outside, "outside the project"),
        ("SUPERCOV_SOURCE_ROOTS", "linked", "linked"),
        (
            "SUPERCOV_COMMAND_TIMEOUT_MS",
            "soon",
            "SUPERCOV_COMMAND_TIMEOUT_MS",
        ),
    ] {
        let ran = project.supercov_with(&["--", "make", "test"], &[(name, value)]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{name}={value}: {said}");
        assert!(said.contains(named), "{name}={value}: {said}");
        assert!(!said.contains("panicked at"), "{name}={value}: {said}");
    }
    let runs = project.supercov(&["runs", "--json"]).json();
    assert_eq!(runs["data"]["runs"].as_array().map(Vec::len), Some(0));
}

/// A command that builds and runs none of the measured source has nothing to
/// publish, and neither has a project of tests alone.
#[test]
fn a_command_that_runs_no_source_publishes_nothing() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-nothing", &[]);
    project.edit("Makefile", "\t./w_test", "\ttrue");
    let ran = project.supercov(&["--", "make", "test"]);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(
        said.contains("no program with Supercov's probes ran, though `make test` passed"),
        "{said}"
    );
    std::fs::remove_dir_all(project.root.join("src")).unwrap();
    let ran = project.supercov(&["--", "make", "test"]);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(
        said.contains("no C or C++ source files were found to measure"),
        "{said}"
    );
}

/// A query recomputes what a run was of to judge whether it is current. Where
/// it cannot, the run reads as stale.
#[test]
fn a_cpp_run_whose_inputs_cannot_be_read_again_is_stale() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-stale", &[]);
    project.supercov(&["--", "make", "test"]).succeeds();
    let read = |environment: &[(&str, &str)]| {
        let read = project.supercov_with(&["runs", "latest"], environment);
        format!("{}{}", read.stdout(), read.stderr())
    };
    assert!(!read(&[]).contains("stale run"));
    for (fault, place) in [
        (
            "fs.canonicalize#cpp-run.current-cpp-integrity",
            "cpp-run.current-cpp-integrity",
        ),
        (
            "fs.read_dir#cpp-project.walk.read-dir",
            "cpp-project.walk.read-dir",
        ),
        ("fs.open#integrity.digest-paths", "integrity.digest-paths"),
    ] {
        let said = read(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(said.contains("stale run"), "{fault}: {said}");
    }
    project.edit("src/w.c", "n * 2", "n + n");
    assert!(read(&[]).contains("stale run"));
}

/// Ctrl-C ends the run as the signal does, and leaves none behind.
#[test]
fn ctrl_c_during_a_cpp_run_publishes_nothing() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-interrupt",
        &[(
            "tests/w_test.c",
            "#include <stdio.h>\n#include <unistd.h>\nint doubled(int n);\nint main(void)\n{\n    printf(\"%d waiting now\\n\", doubled(4));\n    fflush(stdout);\n    return (int)sleep(60);\n}\n",
        )],
    );
    let mut terminal = common::OnTerminal::start(&project, &["--", "make", "test"]);
    terminal.wait_for("8 waiting now");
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

/// A change to a function reaches the tests that ran it, and one to what a
/// header defines those that ran code of a file that includes it.
#[test]
fn a_change_reaches_the_tests_that_ran_it() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-affected",
        &[
            (
                "Makefile",
                "all: t\nt: tests/t.c src/a.c src/b.c\n\t$(CC) -o $@ $^\ntest: t\n\t./t\n\t./t b\n",
            ),
            (
                "src/limit.h",
                "#define LIMIT 3\nstatic inline int unused(int n) { return n; }\n",
            ),
            (
                "src/a.c",
                "#include \"limit.h\"\nint a(int n) { return n < LIMIT; }\nint other(int n) { return unused(n); }\n",
            ),
            ("src/b.c", "int b(int n) { return n > 1; }\n"),
            (
                "tests/t.c",
                "int a(int);\nint b(int);\nint main(int count, char **words) { (void)words; return count > 1 ? !b(2) : !a(2); }\n",
            ),
        ],
    );
    project.supercov(&["--", "make", "test"]).succeeds();
    let affected = || {
        let names = project.supercov(&["runs", "latest", "tests", "affected", "--names"]);
        names.succeeds()
    };
    let (of_a, of_b) = ("t\n", "t b\n");
    project.edit("src/b.c", "n > 1", "n >= 1");
    assert_eq!(affected(), of_b);
    project.edit("src/b.c", "n >= 1", "/* one */ n > 1");
    assert_eq!(affected(), "");
    project.edit("src/a.c", "unused(n);", "unused(n + 1);");
    assert_eq!(affected(), "");
    project.edit("src/limit.h", "LIMIT 3", "LIMIT 4");
    assert_eq!(affected(), of_a);
    project.edit("tests/t.c", "b(2)", "b(3)");
    assert_eq!(affected(), format!("{of_a}{of_b}"));
}

/// A test that `ctest` judges by its properties went as `ctest` says, not as
/// its program ended.
#[test]
fn a_test_went_as_ctest_says_it_did() {
    if !has(&CMAKE) {
        return;
    }
    let project = project(
        "cpp-ctest-judges",
        &[
            (
                "tests/w_test.c",
                "#include <stdio.h>\n#include <stdlib.h>\nint doubled(int);\nint main(int count, char **words) {\nif (count > 2) puts(words[2]);\nreturn doubled(1) == 2 ? atoi(words[1]) : 1;\n}\n",
            ),
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.16)\nproject(w C)\nenable_testing()\n\
                 add_executable(w src/w.c tests/w_test.c)\n\
                 add_test(NAME said COMMAND w 3 yes)\nadd_test(NAME fails COMMAND w 3)\n\
                 add_test(NAME skips COMMAND w 0 skip)\nadd_test(NAME off COMMAND w 1)\n\
                 set_tests_properties(said PROPERTIES PASS_REGULAR_EXPRESSION yes)\n\
                 set_tests_properties(skips PROPERTIES SKIP_REGULAR_EXPRESSION skip)\n\
                 set_tests_properties(fails PROPERTIES WILL_FAIL TRUE)\n\
                 set_tests_properties(off PROPERTIES DISABLED TRUE)\n",
            ),
        ],
    );
    project
        .supercov(&["--", "ctest", "--test-dir", "build"])
        .succeeds();
    let summary = project.supercov(&["runs", "latest", "--json"]).json();
    let outcomes = &summary["data"]["testOutcomes"];
    assert_eq!(
        (&outcomes["passed"], &outcomes["skipped"]),
        (&2.into(), &2.into()),
        "{outcomes}"
    );
}
