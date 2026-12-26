//! A .NET command's run, from the command line: what it says, what it
//! refuses, and how it ends when a step of its own fails. The commands here
//! run a program of the project's, with no package to install;
//! `scripts/csharp-coverage-integration.mjs` runs the test frameworks.
mod common;

use common::{Project, contains_all};

/// The framework of the .NET SDK that is here. Without one the tests have
/// nothing to run and pass, unless `SUPERCOV_REQUIRE_DOTNET` says that there
/// is to be one.
fn framework() -> Option<String> {
    let asked = std::process::Command::new("dotnet")
        .arg("--version")
        .output();
    let version = asked.ok().filter(|asked| asked.status.success());
    assert!(
        version.is_some() || std::env::var_os("SUPERCOV_REQUIRE_DOTNET").is_none(),
        "SUPERCOV_REQUIRE_DOTNET is set, but `dotnet --version` does not work here"
    );
    let version = String::from_utf8(version?.stdout).unwrap();
    Some(format!("net{}.0", version.split('.').next()?))
}

/// A library of one function, and the program that tests it, committed.
fn project(label: &str, framework: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    let library = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>FRAMEWORK</TargetFramework></PropertyGroup>\n</Project>\n";
    project.write(
        "src/Shop/Shop.csproj",
        &library.replace("FRAMEWORK", framework),
    );
    project.write(
        "src/Shop/Price.cs",
        "namespace Shop;\n\npublic static class Price\n{\n    public static int Double(int n)\n    {\n        return n > 0 ? n * 2 : 0;\n    }\n}\n",
    );
    let program = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>FRAMEWORK</TargetFramework><OutputType>Exe</OutputType></PropertyGroup>\n  <ItemGroup><ProjectReference Include=\"../../src/Shop/Shop.csproj\" /></ItemGroup>\n</Project>\n";
    project.write(
        "tests/Checks/Checks.csproj",
        &program.replace("FRAMEWORK", framework),
    );
    project.write(
        "tests/Checks/Program.cs",
        "return Shop.Price.Double(2) == 4 ? 0 : 1;\n",
    );
    project.write(".gitignore", "bin/\nobj/\n.supercov/\n");
    for (file, text) in files {
        project.write(file, text);
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

const CHECKS: [&str; 5] = ["--", "dotnet", "run", "--project", "tests/Checks"];

/// Whether the run made to fail at `place` did: a fault nothing reaches
/// would leave the run to pass for any reason.
fn fired_at(stderr: &str, place: &str) -> bool {
    let mut lines = stderr.lines();
    lines.any(|line| line.contains("test fault at") && line.contains(place))
}

/// What a program reached is the run's: no test framework says which test it
/// was for, and where the project says it has tests, the run does. What the
/// program wrote in the copy is in the project afterwards.
#[test]
fn a_program_s_run_counts_as_a_whole() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-program",
        &framework,
        &[(
            "tests/Checks/Program.cs",
            "System.IO.File.WriteAllText(\"report.txt\", $\"{Shop.Price.Double(4)}\");\n",
        )],
    );
    let tests = "<IsTestProject>true</IsTestProject></PropertyGroup>";
    project.edit("tests/Checks/Checks.csproj", "</PropertyGroup>", tests);
    let ran = project.supercov(&CHECKS);
    contains_all(
        &ran.stderr(),
        &[
            "[supercov] detected C#; instrumenting 1 source file(s)",
            "[supercov] synced 1 file(s) the command created or changed back to the project: report.txt",
            "[supercov] tests/Checks/Checks.csproj: the project uses no test framework that Supercov knows (xUnit, NUnit, MSTest), and its tests are not told apart",
            "[supercov] C# coverage: 0 test(s) across 1 source file(s)",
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
    assert!(gaps.contains("src/Shop/Price.cs"), "{gaps}");
    let assessed = project.supercov(&["runs", "latest", "assertions", "assess"]);
    let said = assessed.stderr();
    assert!(
        said.contains("assertions are not assessed for C# yet"),
        "{said}"
    );
    assessed.exits(2);
}

/// Two runs become one of what either reached, which is up to date for as
/// long as the code is.
#[test]
fn runs_of_two_dotnet_commands_add_up() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-merged",
        &framework,
        &[(
            "tests/Checks/Program.cs",
            "return Shop.Price.Double(int.Parse(args[0])) >= 0 ? 0 : 1;\n",
        )],
    );
    let runs = ["2", "0"].map(|argument| {
        let command = [&CHECKS[..], &["--", argument]].concat();
        project.supercov(&command).succeeds();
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
    project.edit("src/Shop/Price.cs", "n * 2", "2 * n");
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(&summary, &["[STALE: instrumented source changed]"]);
}

/// The command's exit code is the run's, and what ran in one that failed is
/// no evidence that anything works.
#[test]
fn a_program_that_fails_proves_nothing() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-fails", &framework, &[]);
    project.edit("tests/Checks/Program.cs", "== 4", "== 5");
    project.supercov(&CHECKS).exits(1);
    let summary = project.supercov(&["runs", "latest"]).succeeds();
    contains_all(
        &summary,
        &["status: wrapped command exited 1 — coverage below is diagnostic and cannot gate"],
    );
}

/// A run that leaves branches out answers for lines as a full run does.
#[test]
fn a_csharp_run_of_lines_leaves_branches_out() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-lines", &framework, &[]);
    let line = |metric: &[&str], kind: &str| {
        project.supercov(&[metric, &CHECKS].concat()).succeeds();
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

/// Each step of a run failing alone, and the command unable to start, ends
/// the run saying so. The next run is clean.
#[cfg(unix)]
#[test]
fn a_csharp_run_whose_own_step_fails_says_so() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-own-step", &framework, &[]);
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#csharp-project.walk.read-dir",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#csharp-run.create-dir-all",
        "fs.create_dir_all#csharp-tools.made-whole",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.create_dir_all#csharp-run.number.create-dir-all",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "spawn",
        "fs.read_dir#csharp-map.read-builds.read-dir",
        "fs.read_to_string#csharp-map.read-builds.note",
        "fs.read#csharp-map.read-builds.map",
        "fs.read#csharp-map.measured",
        "fs.read_dir#csharp-evidence.read-dir",
        "fs.read#csharp-evidence.read",
        "report-request",
        "fs.create_dir_all#evidence-archive.write-entries.create-dir-all",
        "fs.create_dir_all#lifecycle.publish-run-with-fault.create-dir-all",
        "fs.create_dir_all#csharp-run.finalize-published-run",
        "copy-release",
    ] {
        let ran = project.supercov_with(&CHECKS, &[("SUPERCOV_TEST_FAULT", fault)]);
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
    }
    project.supercov(&CHECKS).succeeds();
}

/// Supercov's own part of the compiler is started again where it did not
/// start. Where it never does, the library that code with probes calls is the
/// one thing a build cannot do without; with that there from another run, the
/// project is built as ever and the run says what was not measured.
#[cfg(unix)]
#[test]
fn a_project_that_cannot_be_compiled_with_probes_is_named() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-unmeasured", &framework, &[]);
    let start = "spawn#csharp-tools.compiler.start";
    let every = Vec::from_iter((1..=12).map(|call| format!("{start}@{call}"))).join(",");
    let run = |fault: &str| {
        let ran = project.supercov_with(&CHECKS, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = format!("{}{}", ran.stdout(), ran.stderr());
        assert!(
            fired_at(&ran.stderr(), "csharp-tools.compiler.start"),
            "{said}"
        );
        (ran.code(), said)
    };
    let (code, said) = run(&every);
    assert_eq!(code, 1, "{said}");
    contains_all(&said, &["error SC0001: C# cannot be measured here"]);
    let (code, said) = run(start);
    assert_eq!(code, 0, "{said}");
    assert!(!said.contains("is not measured"), "{said}");
    project.edit("src/Shop/Price.cs", "n * 2", "2 * n");
    let (code, said) = run(&every);
    assert_eq!(code, 1, "{said}");
    contains_all(
        &said,
        &[
            "[supercov] src/Shop/Shop.csproj: it is not measured, and was compiled as it is: ",
            "no project that Supercov measures could be compiled with probes; no run was published",
        ],
    );
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_csharp_run_refuses_what_it_cannot_use() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-refuses", &framework, &[]);
    let outside = Project::empty("csharp-refuses-outside");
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
        let ran = project.supercov_with(&CHECKS, &[(name, value)]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{name}={value}: {said}");
        assert!(said.contains(named), "{name}={value}: {said}");
        assert!(!said.contains("panicked at"), "{name}={value}: {said}");
    }
    let runs = project.supercov(&["runs", "--json"]).json();
    assert_eq!(runs["data"]["runs"].as_array().map(Vec::len), Some(0));
}

/// What is not measured is said before anything runs: F# and Visual Basic,
/// and a repository of tests alone that names no source.
#[test]
fn a_dotnet_project_without_csharp_of_its_own_says_so() {
    for (file, text, named) in [
        (
            "src/Shop/Shop.fsproj",
            "<Project />\n",
            "are F#'s or Visual Basic's",
        ),
        (
            "samples/Shop/Shop.csproj",
            "<Project />\n",
            "no C# source files were found",
        ),
    ] {
        let project = Project::empty("csharp-none");
        project.write(file, text);
        project.write("samples/Shop/Shop.cs", "class Shop;\n");
        let ran = project.supercov(&["--", "dotnet", "test"]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{said}");
        assert!(said.contains(named), "{said}");
    }
}

/// A project that does not compile says what the compiler says without
/// Supercov, and there is no run.
#[test]
fn a_csharp_project_that_does_not_compile_says_why() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-broken", &framework, &[]);
    project.edit("src/Shop/Price.cs", "n * 2 : 0;", "missing : \"\";");
    let ran = project.supercov(&CHECKS);
    let said = format!("{}{}", ran.stdout(), ran.stderr());
    assert_eq!(ran.code(), 1, "{said}");
    // The compiler names the project's own file.
    assert!(!ran.stdout().contains(".supercov"), "{said}");
    contains_all(
        &said,
        &[
            "Price.cs(7,24): error CS0103: The name 'missing' does not exist in the current context",
            "the test command exited 1 before any test reported an outcome",
        ],
    );
}

/// A command that runs none of the measured source has nothing to publish,
/// and neither has one that builds nothing.
#[test]
fn a_dotnet_command_that_runs_no_source_publishes_nothing() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-nothing",
        &framework,
        &[("tests/Checks/Program.cs", "return 0;\n")],
    );
    for (command, named) in [
        (
            &CHECKS[..],
            "it ran none of the source files Supercov measures; no run was published",
        ),
        (
            &["--", "dotnet", "--version"],
            "no C# project was built in Supercov's copy of the project",
        ),
    ] {
        let ran = project.supercov(command);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{said}");
        assert!(said.contains(named), "{said}");
    }
}

/// A query recomputes what a run was of to judge whether it is current. Where
/// it cannot, the run reads as stale.
#[test]
fn a_csharp_run_whose_inputs_cannot_be_read_again_is_stale() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project("csharp-stale", &framework, &[]);
    project.supercov(&CHECKS).succeeds();
    let read = |environment: &[(&str, &str)]| {
        let read = project.supercov_with(&["runs", "latest"], environment);
        format!("{}{}", read.stdout(), read.stderr())
    };
    assert!(!read(&[]).contains("stale run"));
    for (fault, place) in [
        (
            "fs.canonicalize#csharp-run.current-csharp-integrity",
            "csharp-run.current-csharp-integrity",
        ),
        (
            "fs.read_dir#csharp-project.walk.read-dir",
            "csharp-project.walk.read-dir",
        ),
        ("fs.open#integrity.digest-paths", "integrity.digest-paths"),
    ] {
        let said = read(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(said.contains("stale run"), "{fault}: {said}");
    }
    project.edit("src/Shop/Price.cs", "n * 2", "n + n");
    assert!(read(&[]).contains("stale run"));
}

/// Ctrl-C ends the run as the signal does, and leaves none behind.
#[cfg(unix)]
#[test]
fn ctrl_c_during_a_csharp_run_publishes_nothing() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-interrupt",
        &framework,
        &[(
            "tests/Checks/Program.cs",
            "System.Console.WriteLine(Shop.Price.Double(4) == 8 ? \"waiting now\" : \"\");\nSystem.Threading.Thread.Sleep(60_000);\n",
        )],
    );
    let mut terminal = common::OnTerminal::start(&project, &CHECKS);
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
