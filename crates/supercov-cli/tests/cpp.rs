//! A C or C++ command's run, from the command line: what it says, what it
//! refuses, and how it ends when a step of its own fails. The tests here are
//! programs that `make` or `ctest` runs, with no framework to install;
//! `scripts/cpp-coverage-integration.mjs` runs GoogleTest and the others.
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

/// What `make` calls the compiler where it is told of none, and MinGW's name.
const CC: &str = if cfg!(windows) { "gcc" } else { "cc" };
const MAKE: [&str; 2] = ["make", CC];
const CMAKE: [&str; 4] = ["cmake", "ctest", "make", CC];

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
    if cfg!(windows) {
        // Its `make` knows no `cc`.
        let makefile = project.read("Makefile");
        project.write("Makefile", &format!("CC = {CC}\n{makefile}"));
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

/// Does what Meson does of a project of one test.
#[cfg(unix)]
const MESON: &str = r#"#!/bin/sh
case $1 in
setup)
    [ $# = 3 ] || { [ "$2" = -Dmode=fast ] && [ "$CC" = cc ] || exit 3; shift; }
    mkdir -p "$2/meson-private"
    echo "$3" > "$2/meson-private/coredata.dat" ;;
compile)
    from=$(cat "$3/meson-private/coredata.dat")
    cc -o "$3/w_test" "$from/src/w.c" "$from/tests/w_test.c" ;;
test)
    "$3/w_test" ;;
esac
"#;

#[test]
fn a_static_c_function_records_each_short_circuit_path() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-static-condition",
        &[
            (
                "src/w.c",
                "static int both(int a, int b) { if (a && b) return 1; return 0; }\nint check(int a, int b) { return both(a,b); }\n",
            ),
            (
                "tests/w_test.c",
                "int check(int,int);\nint main(void) { return check(0,1) || check(1,0) || !check(1,1); }\n",
            ),
        ],
    );
    project.supercov(&["--", "make", "test"]).succeeds();
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["Branches   100.00% (2/2)", "MC/DC      100.00% (2/2)"],
    );
}

/// What a test reached is told whole, however much of it there is: it is
/// written 1,024 numbers at a time.
#[test]
fn a_test_may_reach_more_than_is_written_at_once() {
    if !has(&MAKE) {
        return;
    }
    let mut source = "int doubled(int n)\n{\n    int sum = 0;\n".to_owned();
    source.extend((0..2500).map(|_| "    sum += n > 5 ? 2 : 1;\n"));
    source.push_str("    return sum / 1250;\n}\n");
    let project = project("cpp-many", &[("src/w.c", &source)]);
    project.supercov(&["--", "make", "test"]).succeeds();
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &[
            "Lines      100.00% (2503/2503)",
            "Branches   50.00% (2500/5000)",
        ],
    );
}

/// A build that Meson set up is set up in the copy with the same options and
/// compiler, and one that is not there yet as Meson would.
#[cfg(unix)]
#[test]
fn a_build_of_meson_is_set_up_again_in_the_copy() {
    use std::os::unix::fs::PermissionsExt;
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-meson",
        &[
            ("meson.build", "project('w', 'c')\n"),
            (".gitignore", "build/\n"),
            ("tools/meson", MESON),
        ],
    );
    let meson = project.root.join("tools/meson");
    std::fs::set_permissions(&meson, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut paths = vec![project.root.join("tools")];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let paths = std::env::join_paths(paths).unwrap().into_string().unwrap();
    let measures = |variables: &[(&str, &str)]| {
        let mut command = project.supercov_command(&["--", "meson", "test", "-C", "build"]);
        // A compiler named to these tests would be named to Meson.
        command.env_remove("CC").env_remove("CXX");
        command.env("PATH", &paths).envs(variables.iter().copied());
        let ran = command.output().unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{said}");
        assert!(said.contains("coverage: 1 test(s) across 1"), "{said}");
    };
    measures(&[]);
    project.write(
        "build/meson-private/cmd_line.txt",
        "[options]\nmode = fast\n",
    );
    project.write(
        "build/meson-info/intro-compilers.json",
        r#"{"host": {"c": {"exelist": ["ccache", "cc"]}}}"#,
    );
    measures(&[]);
    // Set up already, and with a compiler somebody named.
    measures(&[("CC", "cc")]);
}

/// A compiler with the options of Visual Studio's, for the systems it is not
/// for.
#[cfg(unix)]
const CL: &str = r##"#!/bin/sh
# Takes the options of cl and says what it does as cl would, with cc for the
# work. A line with `REFUSED` is an error for as long as a probe is in it: at
# its first letter, in the column and so many lines below that `REFUSED@9+2`
# says. `NOTED` is one that only a note says the place of, and with `NEVER` no
# file is taken that has any of Supercov's.
set -e
objects= object= program= stops= checks= includes= flags= sources=
while [ $# -gt 0 ]; do
    case $1 in
    /c) stops=1 ;;
    /Zs) checks=1 ;;
    /showIncludes) includes=1 ;;
    /Fo*) object=${1#/Fo} ;;
    /Fe*) program=${1#/Fe} ;;
    /I) flags="$flags -I$2"; shift ;;
    /I*) flags="$flags -I${1#/I}" ;;
    /D*) flags="$flags -D${1#/D}" ;;
    *.c) sources="$sources $1" ;;
    *.obj) objects="$objects $1" ;;
    /*.c) sources="$sources $1" ;;
    esac
    shift
done
failed=0
for source in $sources; do
    echo "${source##*/}"
    [ -z "$includes" ] || echo 'Note: including file: C:/sdk/stdio.h'
    awk -v file="$source" '
        /^#line [0-9]+/ { row = $2 - 1; next }
        { row++ }
        /REFUSED|NOTED/ && /__scv|__SCV/ {
            column = 1
            below = 0
            if (match($0, /@[0-9]+/)) column = substr($0, RSTART + 1, RLENGTH - 1)
            if (match($0, /@[0-9]+[+][0-9]+/)) below = substr($0, RSTART + index(substr($0, RSTART), "+"), 1)
            place = file "(" row + below "," column "): "
            if (/NOTED/) print "C:/sdk/stdio.h(1): fatal error C1000: refused\n" place "note: by this"
            else print place "error C2000: refused"
            bad = 1
        }
        /NEVER/ { never = row }
        /scv_rt[.]h/ { ours = 1 }
        END {
            if (never && ours) { print file "(" never "): error C3000: never"; bad = 1 }
            exit bad
        }' "$source" || { failed=2; continue; }
    [ -z "$checks" ] || continue
    name=${source##*/}
    case $object in
    '') to=${name%.c}.obj ;;
    */) to=$object${name%.c}.obj ;;
    *) to=$object ;;
    esac
    cc -w $flags -c -o "$to" "$source" 2> cl.err || { sed 's/^\([^:]*\):\([0-9]*\):\([0-9]*\): error:/\1(\2,\3): error C1000:/' cl.err; failed=2; continue; }
    # What the linker would be told.
    if objcopy -O binary --only-section=.scv --set-section-flags .scv=alloc "$to" cl.scv 2> cl.err; then
        od -An -v -tu4 -w4 cl.scv | awk '{ printf " /FAILIFMISMATCH:\"scv%d=1\"", $1 }' > cl.told
        objcopy --remove-section=.scv --add-section .drectve=cl.told "$to"
    fi
    objects="$objects $to"
done
[ $failed = 0 ] && [ -z "$stops$checks" ] && cc -o "${program:-a.out}" $objects
exit $failed
"##;

/// Every way an error can point at a probe: into it, by a note, on its line,
/// and near it.
#[cfg(unix)]
const REFUSED: &str = r##"#include "w.h"
int doubled(int n)
{
    if (n > 7) return 7;   /* REFUSED@16 */

    if (n > 8) {
        n -= 8;            /* NOTED@9 */
    }

    if (n > 9) return 9;   /* REFUSED@70 */



    if (n > 10) return 10; /* REFUSED@1+2 */
#ifdef ELSEWHERE
    return 3;
#endif
    return n * 2;
}
"##;

/// Where the compiler has Visual Studio's options, what it refuses is taken
/// out by the errors it writes, one file at a time; and a file it takes no
/// probe in is compiled as it is.
#[cfg(unix)]
#[test]
fn what_a_compiler_like_visual_studio_s_refuses_is_taken_out() {
    use std::os::unix::fs::PermissionsExt;
    if !has(&MAKE) {
        return;
    }
    // What Microsoft's own leaves in an object is put there by a tool that
    // macOS does not have.
    let microsoft = cfg!(target_os = "linux").then_some("cl");
    for name in std::iter::once("clang-cl").chain(microsoft) {
        let tool = format!("tools/{name}");
        let project = project(
            name,
            &[
                (
                    "Makefile",
                    "test: w_test\n\t./w_test\n\nw_test: src/w.c tests/w_test.c\n\t$(CC) /nologo /I src /c src/w.c tests/w_test.c\n\t$(CC) /nologo /Few_test w.obj w_test.obj\n",
                ),
                (".gitignore", "cl.*\n"),
                ("src/w.h", "int doubled(int n);\n"),
                ("src/w.c", REFUSED),
                (&tool, CL),
            ],
        );
        let compiler = project.root.join(&tool);
        std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut paths = vec![project.root.join("tools")];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let paths = std::env::join_paths(paths).unwrap().into_string().unwrap();
        let measures = || {
            let compiler = format!("CC={name}");
            let command = ["--", "make", "test", &compiler];
            let ran = project.supercov_with(&command, &[("PATH", &paths)]);
            assert_eq!(ran.code(), 0, "{}", ran.stderr());
            let file = ["runs", "latest", "file", "src/w.c", "--limit", "0"];
            project.supercov(&file).succeeds()
        };
        let said = measures();
        contains_all(
            &said,
            &["the compiler refuses a probe in 4 statement(s) or function(s) of this file"],
        );
        // What it took says what ran.
        assert!(!said.contains("return n * 2"), "{said}");
        edit_later(
            &project,
            "src/w.c",
            "return n * 2;",
            "return n * 2; // NEVER",
        );
        let said = measures();
        contains_all(
            &said,
            &["Not measured: the compiler refused this file with probes in it"],
        );
    }
}

/// The program is a compiler only where it is started as one of the tools of a
/// copy, by its path or through `PATH`.
#[cfg(unix)]
#[test]
fn a_compiler_is_known_by_its_name_and_place() {
    use std::os::unix::process::CommandExt;
    let project = Project::empty("cpp-tools");
    let program = std::path::PathBuf::from(env!("CARGO_BIN_EXE_supercov"));
    for file in [
        "place.json",
        "none/place.json",
        "tools/a",
        "none/tools/a",
        "bare/tools/a",
    ] {
        project.write(file, "{}");
    }
    project.write("real/gcc", "no program");
    project.write("real/cc", "no program");
    for tool in ["tools/cc", "tools/gcc", "tools/supercov-cl", "other/cc"] {
        let tool = project.root.join(tool);
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&program, tool).unwrap();
    }
    let run = |name: &str, paths: &str, compiling: bool| {
        let paths = paths.split(':').map(|path| project.root.join(path));
        let mut command = std::process::Command::new(&program);
        command.arg0(name.replace('@', &project.root.to_string_lossy()));
        command.args(["-c", "a.c"]).current_dir(&project.root);
        command.env("PATH", std::env::join_paths(paths).unwrap());
        if compiling {
            command.env("SUPERCOV_CPP_COMPILING", "1");
        }
        let ran = command.output().unwrap();
        let said = String::from_utf8_lossy(&ran.stderr).into_owned();
        (ran.status.code().unwrap(), said)
    };
    let missing = "no such program in PATH";
    for (name, paths, compiling, code, says) in [
        ("@/tools/cc", "tools", false, 127, missing),
        ("@/tools/supercov-cl", "tools", false, 127, missing),
        // It is there and cannot be started.
        ("@/tools/gcc", "tools:real", false, 127, "/real/gcc: "),
        ("@/tools/gcc", "tools:real", true, 127, "/real/gcc: "),
        (
            "cc",
            "real:bare/tools:none/tools:tools",
            false,
            127,
            "/real/cc: ",
        ),
        // Supercov itself, by whatever name.
        ("cc", "real:other", false, 2, ""),
        ("@/other/cc", "tools", false, 2, ""),
        ("supercov", "tools", false, 2, ""),
    ] {
        let (ended, said) = run(name, paths, compiling);
        assert_eq!(ended, code, "{name} {paths}: {said}");
        assert!(said.contains(says), "{name} {paths}: {said}");
    }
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
    // The program is the test of what it includes.
    let asked = ["runs", "latest", "assertions", "assess", "--dry-run"];
    let asked = project.supercov(&asked).exits(0);
    assert!(asked.contains(": 1 executed statements"), "{asked}");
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
    project.write("CMakeLists.txt", "project(w C)\n");
    is("make check");
    project.edit("Makefile", "\ncheck:", "\nrest:");
    assert!(!plan().contains("make"), "{}", plan());
    project.write("CMakeLists.txt", "project(w C)\nenable_testing()\n");
    is("ctest --test-dir build");
    project.write("CMakeCache.txt", "");
    is("ctest --test-dir .");
    std::fs::remove_file(project.root.join("CMakeCache.txt")).unwrap();
    project.edit("CMakeLists.txt", "enable_testing()", "include(CTest)");
    project.write("out/debug/CMakeCache.txt", "");
    is("ctest --test-dir out/debug");
    project.write("out/release/CMakeCache.txt", "");
    is("out/debug, out/release");
    project.write("build/CMakeCache.txt", "");
    is("ctest --test-dir build");
    let several = "CMAKE_CONFIGURATION_TYPES:STRING=Release;Debug\n";
    project.write("build/CMakeCache.txt", several);
    is("ctest --test-dir build -C Debug");
    project.edit("build/CMakeCache.txt", ";Debug", "");
    is("ctest --test-dir build -C Release");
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
    let said = format!("{}{}", ran.stdout(), ran.stderr()).replace('\\', "/");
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
        "fs.canonicalize#main.cpp-program",
        "fs.canonicalize#cpp-run.canonicalize",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#cpp-project.walk.read-dir",
        "fs.read_dir#cpp-project.walk.read-dir@2",
        "fs.file_type#cpp-project.walk.file-type",
        "fs.read#cpp-project.judge",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.create_dir_all#workspace.ensure-container",
        "fs.symlink_metadata#cpp-run.forget-evidence",
        "fs.create_dir_all#cpp-run.evidence",
        // The first is of the project's own, which the copy's stand in for.
        "fs.read#cpp-project.prepare.read@2",
        "fs.create_dir_all#cpp-compiler.make-tools",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "fs.read_dir#workspace.walk-output-files.read-dir@4",
        #[cfg(unix)]
        "signal-install",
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

/// The link time must be there for the next build. If the run cannot save
/// it, say which file was in the way and recover on the next run.
#[test]
fn a_cpp_run_records_the_time_of_the_program() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-link", &[]);
    let command = ["--", "make", "test"];
    project.supercov(&command).succeeds();
    let name = project.root.file_name().unwrap().to_string_lossy();
    let copies = project.root.join(".supercov/workspaces/workspace");
    let link = copies.join(format!(".{name}.cpp/last-link.json"));
    #[cfg(unix)]
    {
        let program = copies.join(name.as_ref()).join("w_test");
        let time = std::fs::metadata(program).unwrap().modified().unwrap();
        let seconds = time
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(std::fs::read_to_string(&link).unwrap(), seconds.to_string());
    }
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir(&link).unwrap();
    let ran = project.supercov(&command);
    assert_ne!(ran.code(), 0);
    assert!(ran.stderr().contains("last-link.json"), "{}", ran.stderr());
    std::fs::remove_dir(&link).unwrap();
    project.supercov(&command).succeeds();

    // A copy made before the link time was recorded cannot vouch for
    // its switches, even when it still has the list of programs to run.
    let shard = ["mutants", "--shard", "1/2", "--", "make", "test"];
    project.supercov(&shard).succeeds();
    std::fs::remove_file(&link).unwrap();
    let again = project.supercov(&["runs", "latest", "mutants", "test"]);
    assert!(
        again.stderr().contains("instrumenting"),
        "{}",
        again.stderr()
    );
    again.succeeds();
    assert!(link.is_file());
}

/// A verdict from a program that might have lacked switches is no proof.
/// Measure and test again once, then keep the new run.
#[test]
fn a_cpp_run_replaces_verdicts_from_before_the_link_check() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-upgrade", &[]);
    let command = ["mutants", "--", "make", "test"];
    project.supercov(&command).succeeds();
    let first = project.latest();
    let file = format!(".supercov/runs/{first}/run.json");
    let mut run: serde_json::Value = serde_json::from_str(&project.read(&file)).unwrap();
    let old = "supercov-cpp-cpp-owned-v1";
    assert_ne!(run["integrity"]["instrumenterVersion"], old);
    run["integrity"]["instrumenterVersion"] = old.into();
    project.write(&file, &run.to_string());

    let fresh = project.supercov(&command).succeeds();
    assert!(!fresh.contains("kept from"), "{fresh}");
    assert!(!fresh.contains("ran 0 mutant(s)"), "{fresh}");
    let second = project.latest();
    assert_ne!(first, second);
    let again = project.supercov(&command).succeeds();
    assert!(again.contains("ran 0 mutant(s)"), "{again}");
    assert_eq!(project.latest(), second);
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_cpp_run_refuses_what_it_cannot_use() {
    let project = project("cpp-refuses", &[]);
    let outside = Project::empty("cpp-refuses-outside");
    let outside = format!("src,{}", outside.root.display());
    #[cfg(unix)]
    std::os::unix::fs::symlink("src", project.root.join("linked")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir("src", project.root.join("linked")).unwrap();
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
#[cfg(unix)]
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
    // The test's own file may be one of those that include it.
    project.edit(
        "tests/t.c",
        "int a(int);",
        "#include \"../src/limit.h\"\nint a(int);",
    );
    project.supercov(&["--", "make", "test"]).succeeds();
    project.edit("src/limit.h", "LIMIT 4", "LIMIT 5");
    assert_eq!(affected(), format!("{of_a}{of_b}"));
    // One that ran what is in the header is judged by what it ran.
    project.edit("tests/t.c", "return count", "return unused(0) + count");
    project.supercov(&["--", "make", "test"]).succeeds();
    project.edit("src/limit.h", "return n;", "return n + 1;");
    assert_eq!(affected(), format!("{of_a}{of_b}"));
    project.edit("src/limit.h", "LIMIT 5", "LIMIT 6");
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

/// The mutants of the latest run by what they are, `9 < to <=`, and how each
/// went; and what `supercov mutants` printed.
fn verdicts(project: &Project) -> Vec<String> {
    let listed = project.supercov(&["runs", "latest", "mutants", "--json", "--limit", "0"]);
    let listed = serde_json::from_str::<serde_json::Value>(&listed.succeeds()).unwrap();
    let mutants = listed["data"]["mutants"].as_array().unwrap().iter();
    let mut rows = mutants
        .map(|mutant| {
            let strong = &mutant["strong"];
            format!(
                "{}:{} {} -> {}: {}{}",
                mutant["file"].as_str().unwrap(),
                mutant["span"]["start"][0],
                mutant["original"].as_str().unwrap(),
                mutant["replacement"].as_str().unwrap(),
                strong["status"].as_str().unwrap_or("not run"),
                strong["reason"]
                    .as_str()
                    .map_or(String::new(), |reason| format!(" ({reason})")),
            )
        })
        .collect::<Vec<_>>();
    rows.sort();
    rows
}

const MUTATED: &str = "#include <stdlib.h>\n\
    int less(int a, int b) { return a<b; }\n\
    int sum(int n) {\n\
    int all = 0; long long i;\n\
    for (i = 0; i < n; i++)\n\
    all += i;\n\
    return all;\n\
    }\n\
    char at(const char *text, int n) { return text[-n]; }\n\
    int never(int n) { return !n; }\n";

/// The C library's own tests of the mutants of `MUTATED`: `less` leaves its
/// boundary out, `sum` without an end, and nothing calls `never`.
const TESTED: &str = "#include <stdlib.h>\n\
    #include <string.h>\n\
    int less(int, int);\n\
    int sum(int);\n\
    char at(const char *, int);\n\
    int main(int count, char **words) {\n\
    const char *what = count > 1 ? words[1] : \"\";\n\
    if (!strcmp(what, \"less\")) return less(1, 2) && !less(2, 1) ? 0 : 1;\n\
    if (!strcmp(what, \"sum\")) return sum(4) == 6 ? 0 : 1;\n\
    if (!strcmp(what, \"at\")) return at(\"abc\" + 2, 2) == 'a' ? 0 : 1;\n\
    return 1;\n\
    }\n";

/// Every mutant in one build, run in the program that build made with the
/// tests that reached it, and said to be what it is.
#[test]
fn the_mutants_of_a_build_run_in_its_programs() {
    if !has(&CMAKE) {
        return;
    }
    let project = project(
        "cpp-mutants",
        &[
            ("src/w.c", MUTATED),
            ("tests/w_test.c", TESTED),
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.16)\nproject(w C)\nenable_testing()\n\
                 add_executable(w src/w.c tests/w_test.c)\n\
                 add_test(NAME less COMMAND w less)\nadd_test(NAME sum COMMAND w sum)\n\
                 add_test(NAME at COMMAND w at)\n",
            ),
        ],
    );
    let shard = [
        "mutants",
        "--shard",
        "1/2",
        "--",
        "ctest",
        "--test-dir",
        "build",
    ];
    let ran = project.supercov_with(&shard, &[("W_SECRET", "value")]);
    contains_all(&ran.stderr(), &["mutant(s) of C and C++ in"]);
    // The programs of a run with mutants are those that run what is left.
    let pass = ["runs", "latest", "mutants", "test"];
    let rest = project.supercov(&pass).stderr();
    contains_all(&rest, &["mutant(s) of C and C++ in"]);
    assert!(!rest.contains("instrumenting"), "{rest}");
    let expected = [
        "src/w.c:10 !n -> n: no-coverage",
        "src/w.c:2 a<b -> a<=b: survived",
        "src/w.c:2 a<b -> a>=b: killed",
        "src/w.c:5 i < n -> i <= n: killed",
        "src/w.c:5 i < n -> i >= n: killed",
        "src/w.c:5 i++ -> i--: timeout",
        "src/w.c:6 all += i -> all -= i: killed",
        "src/w.c:9 -n -> n: killed",
    ];
    let said = verdicts(&project);
    let said = said.iter().map(|row| row.split(" (").next().unwrap());
    assert_eq!(said.collect::<Vec<_>>(), expected);
    // What the programs ran with may be secret, and is written down nowhere.
    let kept = std::process::Command::new("grep")
        .args(["-rlF", "W_SECRET", ".supercov"])
        .current_dir(&project.root)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&kept.stdout), "");
    // The programs of a run without mutants are not those to run.
    project
        .supercov(&["--", "ctest", "--test-dir", "build"])
        .succeeds();
    // Rebuilding just for the mutants leaves everything in the copy.
    // It should never take an inventory for writing outputs back.
    let rebuilt = project.supercov_with(
        &pass,
        &[(
            "SUPERCOV_TEST_FAULT",
            "fs.read_dir#workspace.walk-output-files.read-dir",
        )],
    );
    contains_all(
        &rebuilt.stderr(),
        &["instrumenting 1 source file(s)", "ran 7 mutant(s)"],
    );
    let said = verdicts(&project);
    let said = said.iter().map(|row| row.split(" (").next().unwrap());
    assert_eq!(said.collect::<Vec<_>>(), expected);
}

/// Where the program alone does not say how a test went, or cannot run in a
/// directory of its own, a mutant's tests run as the command had them.
#[test]
fn mutants_run_the_way_their_tests_can() {
    if !has(&CMAKE) {
        return;
    }
    let small = |name: &str| format!("int {name}(int n) {{ return n == 2; }}\n");
    let main = |name: &str, rest: &str| {
        format!(
            "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <unistd.h>\nint {name}(int);\nint main(void) {{\n{rest}\n}}\n"
        )
    };
    let project = project(
        "cpp-mutant-ways",
        &[
            ("src/w.c", ""),
            ("src/said.c", &small("said")),
            ("src/here.c", &small("here")),
            ("src/once.c", &small("once")),
            ("src/wrote.c", &small("wrote")),
            ("src/run.c", &small("run")),
            (
                "tests/said.c",
                &main("said", "puts(said(2) ? \"yes\" : \"no\"); return 0;"),
            ),
            (
                "tests/here.c",
                &main(
                    "here",
                    "char at[4096]; return getcwd(at, 4096) && strstr(at, \"yards\") ? 3 : !here(2);",
                ),
            ),
            // It passes the first time only: nothing can be said of its mutants.
            (
                "tests/once.c",
                &main(
                    "once",
                    "const char *mark = getenv(\"W_MARK\"); if (!access(mark, F_OK)) return 3; fclose(fopen(mark, \"w\")); return !once(2);",
                ),
            ),
            // It leaves behind what it would trip over, in its own directory.
            (
                "tests/wrote.c",
                &main(
                    "wrote",
                    "FILE *file = fopen(\"left\", \"r\"); if (file && getc(file) != 'y') return 3; if (file) fclose(file);\n\
                     file = fopen(\"left\", \"w\"); fputs(\"n\", file); fclose(file); if (!wrote(2)) return 1;\n\
                     file = fopen(\"left\", \"w\"); fputs(\"y\", file); fclose(file); return 0;",
                ),
            ),
            (
                "tests/run.c",
                &main("run", "puts(run(2) ? \"yes\" : \"no\"); return 0;"),
            ),
            ("tests/run.sh", "test \"$(\"$1\")\" = yes\n"),
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.16)\nproject(w C)\nenable_testing()\n\
                 foreach(name said here once wrote run)\n\
                 add_executable(${name} src/${name}.c tests/${name}.c)\n\
                 endforeach()\n\
                 foreach(name said here once wrote)\nadd_test(NAME ${name} COMMAND ${name})\nendforeach()\n\
                 add_test(NAME run COMMAND sh ${CMAKE_SOURCE_DIR}/tests/run.sh $<TARGET_FILE:run>)\n\
                 set_tests_properties(said PROPERTIES PASS_REGULAR_EXPRESSION yes)\n",
            ),
        ],
    );
    let mark = project.root.join(".git/mark");
    let command = ["mutants", "--", "ctest", "--test-dir", "build"];
    let ran = project.supercov_with(&command, &[("W_MARK", mark.to_str().unwrap())]);
    let shown = ran.stderr();
    let said = verdicts(&project);
    let is = |file: &str, how: &str| {
        let row = format!("src/{file}.c:1 n == 2 -> n != 2: {how}");
        let found = said.iter().any(|said| said.starts_with(&row));
        assert!(found, "{row}: {said:#?} {shown}");
    };
    is("said", "killed");
    is("here", "killed");
    is("wrote", "killed");
    is("once", "error (`");
    let once = said.iter().find(|said| said.contains("once.c")).unwrap();
    let why = "also fails without a mutant (exit ";
    assert!(once.contains(why), "{once}");
    is("run", "killed");
}

/// A project that was configured and built where it is, as Autotools does:
/// nothing is configured again, the objects without probes are not taken for
/// those with them, and a second run compiles nothing.
#[test]
fn a_build_beside_the_sources_goes_on() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-beside",
        &[
            (
                "Makefile",
                "include config.mk\ncheck: t\n\t$(top)/t\nt: w.o w_test.o\n\t$(CC) -o $@ w.o w_test.o\n\t-ln -sf $@ t.link\n\
                 w.o: src/w.c config.h\n\t$(CC) -c -o $@ src/w.c\n\
                 w_test.o: tests/w_test.c\n\t$(CC) -c -o $@ tests/w_test.c\n\
                 config.h: a.in\n\techo configured; touch $@\n\
                 config.mk: config.h\n\techo configured; echo top = $(CURDIR) > $@\n.PHONY: check\n",
            ),
            ("a.in", ""),
            ("src/w.c", "int two(int n) { return n == 2; }\n"),
            (
                "tests/w_test.c",
                "int two(int);\nint main(void) { return !two(2); }\n",
            ),
        ],
    );
    let built = std::process::Command::new(MAKE[0])
        .current_dir(&project.root)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    for (compiled, at) in [(true, "first"), (false, "second")] {
        let ran = project.supercov(&["--", "make", "check"]);
        let said = ran.succeeds();
        assert!(!said.contains("configured"), "{at}: {said}");
        assert_eq!(said.contains("src/w.c"), compiled, "{at}: {said}");
        contains_all(&ran.stderr(), &["1 test(s) across 1 source file(s)"]);
    }
}

/// So does a build that CMake was told to put beside the sources.
#[test]
fn a_build_of_cmake_may_be_beside_the_sources() {
    if !has(&CMAKE) {
        return;
    }
    let project = project("cpp-cmake-beside", &[("CMakeLists.txt", ONE_TEST)]);
    let mut cmake = std::process::Command::new("cmake");
    cmake
        .args(["-S", ".", "-B", "."])
        .current_dir(&project.root);
    common::with_generator(&mut cmake);
    let configured = cmake.output().unwrap();
    assert!(configured.status.success(), "{configured:?}");
    let measures = || {
        let ran = project.supercov(&["--", "ctest"]);
        ran.succeeds();
        contains_all(&ran.stderr(), &["1 test(s) across 1 source file(s)"]);
    };
    measures();
    // What cannot be put in the copy, or read there, ends the next run.
    for fault in [
        "fs.symlink_metadata#cpp-run.forget-replaced",
        "fs.read#cpp-run.last-test-log",
    ] {
        let ran = project.supercov_with(&["--", "ctest"], &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = ran.stderr();
        assert_ne!(ran.code(), 0, "{fault}: {said}");
        assert!(fired_at(&said, fault.split('#').nth(1).unwrap()), "{said}");
    }
    let state = project.root.join(".supercov/workspaces/workspace");
    let name = project.root.file_name().unwrap().to_string_lossy();
    let configure = state.join(format!(".{name}.cpp/configure"));
    let scripts = std::fs::read_dir(&configure).unwrap().flatten();
    for script in scripts.map(|script| script.path()).collect::<Vec<_>>() {
        std::fs::remove_file(&script).unwrap();
        std::fs::create_dir_all(script.join("a")).unwrap();
    }
    let ran = project.supercov(&["--", "ctest"]);
    assert_ne!(ran.code(), 0);
    assert!(ran.stderr().contains("configure"), "{}", ran.stderr());
    std::fs::remove_dir_all(configure).unwrap();
    measures();
}

const ONE_TEST: &str = "cmake_minimum_required(VERSION 3.16)\nproject(w C)\nenable_testing()\n\
                        add_executable(w src/w.c tests/w_test.c)\nadd_test(NAME w COMMAND w)\n";

/// Tests that use none of the project's files measure nothing, and a run that
/// was cut off is cleared away by the next.
#[test]
fn a_run_of_no_measured_file_publishes_nothing() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-none-measured", &[]);
    let makefile = "none:\n\t$(CC) -o none tests/none_test.c\n\t./none\n";
    project.edit(
        "Makefile",
        ".PHONY: test\n",
        &format!(".PHONY: test\n{makefile}"),
    );
    project.write("tests/none_test.c", "int main(void) { return 0; }\n");
    project.write(
        ".supercov/work/run-gone/state.json",
        r#"{"id": "run-gone", "pid": 999999999, "root": "", "workspace": "", "startedAt": "unix-ms-1", "updatedAt": "unix-ms-1", "status": "testing"}"#,
    );
    let ran = project.supercov(&["--", "make", "none"]);
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    contains_all(
        &said,
        &[
            "compiled none of the source files",
            "recovered abandoned run(s)",
        ],
    );
}

/// What a makefile writes a program's output to may be what is tested.
#[test]
fn a_command_that_reads_what_a_program_said_judges_its_mutants() {
    if !has(&MAKE) {
        return;
    }
    for check in [
        "./t > said.txt\n\tgrep -q two said.txt",
        "./t | grep -q two",
    ] {
        let makefile = format!(
            "test: t\n\t{check}\nt: src/w.c tests/w_test.c\n\t$(CC) -o $@ $^\n.PHONY: test\n"
        );
        let project = project(
            "cpp-mutant-said",
            &[
                ("Makefile", &makefile),
                ("src/w.c", "int two(int n) { return n == 2; }\n"),
                (
                    "tests/w_test.c",
                    "#include <stdio.h>\nint two(int);\nint main(void) { puts(two(2) ? \"two\" : \"more\"); return 0; }\n",
                ),
            ],
        );
        let ran = project.supercov(&["mutants", "--", "make", "test"]);
        let said = verdicts(&project);
        let expected = ["src/w.c:1 n == 2 -> n != 2: killed"];
        assert_eq!(said, expected, "{check}: {} {}", ran.stdout(), ran.stderr());
    }
}

/// What Automake runs is a test each: a script by what it returns, whatever
/// its programs write and whoever reads it, as only `test-driver` knows.
#[cfg(unix)]
#[test]
fn a_test_of_automake_is_one_and_judges_its_mutants() {
    if !has(&MAKE) {
        return;
    }
    let project = project(
        "cpp-automake",
        &[
            (
                "Makefile",
                "check: tool\n\tcd tests && for t in said.sh kept.sh skipped.sh; do \\\n\t  sh ../config/test-driver \\\n\t    --test-name $$t --log-file $$t.log --trs-file $$t.trs --color-tests no -- ./$$t; \\\n\tdone; ! grep FAIL *.trs\ntool: src/w.c src/main.c\n\t$(CC) -o $@ $^\n.PHONY: check\n",
            ),
            (
                "config/test-driver",
                "log=$4 trs=$6\nshift 9\n\"$@\" > $log 2>&1\ncase $? in 0) r=PASS;; 77) r=SKIP;; *) r=FAIL;; esac\necho \":test-result: $r\" > $trs\n",
            ),
            (
                "src/w.c",
                "int two(int n) { return n == 2; }\nint more(int n) { return n > 2; }\n",
            ),
            (
                "src/main.c",
                "#include <stdio.h>\n#include <stdlib.h>\nint two(int);\nint more(int);\nint main(int count, char **words) {\n  int n = atoi(words[1]);\n  (void)count;\n  puts(two(n) ? \"two\" : more(n) ? \"more\" : \"less\");\n  return 0;\n}\n",
            ),
            (
                "tests/said.sh",
                "#!/bin/sh\ntest \"$(../tool 2)\" = two && ../tool 1 | grep less\n",
            ),
            (
                "tests/kept.sh",
                "#!/bin/sh\n../tool 3 > kept.txt\ngrep more kept.txt\n",
            ),
            ("tests/skipped.sh", "#!/bin/sh\n../tool 5\nexit 77\n"),
        ],
    );
    for script in ["said.sh", "kept.sh", "skipped.sh"] {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(project.root.join("tests").join(script), mode).unwrap();
    }
    let ran = project.supercov(&["mutants", "--file", "src/w.c", "--", "make", "check"]);
    contains_all(&ran.stderr(), &["3 test(s) across 2 source file(s)"]);
    let said = verdicts(&project);
    let expected = [
        "src/main.c:8 puts(two(n) ? \"two\" : more(n) ? \"more\" : \"less\") -> removed: not run",
        "src/w.c:1 n == 2 -> n != 2: killed",
        "src/w.c:2 n > 2 -> n <= 2: killed",
        "src/w.c:2 n > 2 -> n >= 2: survived",
    ];
    assert_eq!(said, expected, "{} {}", ran.stdout(), ran.stderr());
    let found = project.supercov(&["runs", "latest", "line", "src/w.c:1"]);
    contains_all(
        &found.stdout(),
        &["tests/said.sh", "tests/kept.sh", "tests/skipped.sh"],
    );
}

/// A pass that cannot read its plan or write what it found, or whose build
/// fails, says so; what it only tidies up may fail.
#[test]
fn a_cpp_pass_whose_own_step_fails_says_so() {
    if !has(&MAKE) {
        return;
    }
    let project = project("cpp-pass-faults", &[]);
    project.supercov(&["--", "make", "test"]).succeeds();
    let pass = |fault: &str| {
        let ran = project.supercov_with(
            &["runs", "latest", "mutants", "test"],
            &[("SUPERCOV_TEST_FAULT", fault)],
        );
        let place = fault.split(['#', '@']).nth(1).unwrap();
        let said = ran.stderr();
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(!said.contains("panicked at"), "{fault}: {said}");
        (ran.code(), said)
    };
    for fault in [
        "fs.read#cpp-strong.plan",
        "fs.open_with#cpp-strong.open",
        "fs.read_dir#cpp-project.walk.read-dir",
        "fs.create_dir_all#cpp-run.evidence",
        "fs.read#cpp-mutants.of-the-build",
        "fs.read#cpp-run.digests-of@3",
    ] {
        let (code, said) = pass(fault);
        assert_ne!(code, 0, "{fault}: {said}");
    }
    // What a pass works in may be kept to be looked at.
    let ran = project.supercov_with(
        &["runs", "latest", "mutants", "test"],
        &[("SUPERCOV_STRONG_KEEP", "1")],
    );
    assert_eq!(ran.code(), 0, "{}", ran.stderr());
    let mut find = std::process::Command::new("find");
    find.args([".supercov", "-name", "yards"])
        .current_dir(&project.root);
    let kept = find.output().unwrap().stdout;
    assert!(cfg!(windows) || !kept.is_empty());
}
