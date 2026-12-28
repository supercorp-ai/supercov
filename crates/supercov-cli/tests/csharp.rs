//! A .NET command's run, from the command line: what it says, what it
//! refuses, and how it ends when a step of its own fails. The commands here
//! run a program of the project's, with no package to install;
//! `scripts/csharp-coverage-integration.mjs` runs the test frameworks.
mod common;

use std::collections::{BTreeMap, BTreeSet};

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
            "var kept = System.Environment.GetEnvironmentVariable(\"MSBUILDDISABLENODEREUSE\");\nSystem.IO.File.WriteAllText(\"report.txt\", $\"{Shop.Price.Double(4)} {kept}\");\n",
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
    // The build's processes are this run's own: they end with it.
    assert_eq!(project.read("report.txt"), "8 1");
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
    // No test of a file of its own ran, so there is no assertion to ask about.
    let asked = ["runs", "latest", "assertions", "assess", "--dry-run"];
    let asked = project.supercov(&asked).exits(0);
    assert!(asked.contains(": 0 executed statements"), "{asked}");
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

/// A run asked for its mutants carries them, and any other's are listed when
/// they are asked for, from the copy it left: the same ones. Those of a file
/// that changed since are not, and neither are any once the copy is of
/// something else. A file two projects compile is listed once.
#[test]
fn a_csharp_run_s_mutants_are_listed_with_it_or_after_it() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-mutants",
        &framework,
        &[
            (
                "src/Shop/Basket.cs",
                "using System;\nusing System.Collections.Generic;\nusing System.Linq;\n\nnamespace Shop;\n\npublic static class Basket\n{\n    static readonly int Free = 10 + 40;\n\n    public static string Name(string of) => \"basket of \" + of;\n\n    public static List<int> Dear(int[] prices)\n    {\n        Func<int, bool> dear = price => price > Free;\n        var query = from price in prices where price > 1 select price;\n        return query.Where(dear).ToList();\n    }\n}\n",
            ),
            (
                "src/Shop/Unused.cs",
                "namespace Shop;\n\npublic interface INothing { }\n",
            ),
            (
                "src/Shop/Quiet.cs",
                "namespace Shop;\n\npublic static class Quiet\n{\n    // Stryker disable once Arithmetic: it is rounded\n    public static int One(int n) => n + 1;\n    public static int Two(int n) => n + 2;\n    public static int Three(int n)\n    {\n        // Stryker disable all\n        n = n + 3;\n        // stryker restore arithmetic\n        return n - 4;\n    }\n}\n",
            ),
            (
                "tests/Checks/Program.cs",
                "return Shop.Price.Double(2) == 4 && Shop.Basket.Dear([1, 60]).Count == 1 && Shop.Basket.Name(\"a\").Length > 0 && Shop.Quiet.One(1) + Shop.Quiet.Two(1) + Shop.Quiet.Three(1) > 0 ? 0 : 1;\n",
            ),
        ],
    );
    let linked = "<ItemGroup><Compile Include=\"../../src/Shop/Price.cs\" />";
    project.edit("tests/Checks/Checks.csproj", "<ItemGroup>", linked);
    let [price, basket, quiet] =
        ["Price", "Basket", "Quiet"].map(|name| format!("src/Shop/{name}.cs"));
    let [price, basket, quiet] = [&price[..], &basket, &quiet];
    // The mutants of the latest run: each one's identity, and what it says.
    let listed_with = |env: &[(&str, &str)]| {
        let command = ["runs", "latest", "mutants", "--json", "--limit", "0"];
        let answer = project.supercov_with(&command, env).json();
        let mutants = answer["data"]["mutants"].as_array().unwrap().iter();
        let known = mutants.map(|mutant| {
            let id = mutant["id"].as_str().unwrap().to_owned();
            (id, mutant["status"].as_str().unwrap().to_owned())
        });
        known.collect::<BTreeMap<_, _>>()
    };
    let listed = || listed_with(&[]);
    let measure = || {
        project.supercov(&CHECKS).succeeds();
    };
    let without = |mutants: &BTreeMap<String, String>, files: &[&str]| {
        let own = mutants.iter();
        let own = own.filter(|(id, _)| !files.iter().any(|file| id.starts_with(file)));
        own.map(|(id, status)| (id.clone(), status.clone()))
            .collect::<BTreeMap<_, _>>()
    };

    let asked = [("SUPERCOV_MUTANTS", "1")];
    project.supercov_with(&CHECKS, &asked).succeeds();
    let with_it = listed();
    for id in [
        "src/Shop/Price.cs:7:16-7:21:EqualityOperator:>=",
        "src/Shop/Price.cs:7:24-7:29:ArithmeticOperator:/",
        // Outside of every function, in a function within a statement of
        // another, and in a query.
        "src/Shop/Basket.cs:9:32-9:39:ArithmeticOperator:-",
        "src/Shop/Basket.cs:15:41-15:53:EqualityOperator:<",
        "src/Shop/Basket.cs:16:48-16:57:EqualityOperator:>=",
    ] {
        assert!(with_it.contains_key(id), "{id}: {with_it:#?}");
    }
    let files = with_it.keys().map(|id| id.split(':').next().unwrap());
    assert_eq!(
        files.collect::<BTreeSet<_>>(),
        [basket, price, quiet].into()
    );
    // Comments that Stryker.NET reads leave the others out.
    let left = without(&with_it, &[basket, price]).into_keys();
    let left = left.collect::<Vec<_>>();
    let known = [
        "13:16-13:21:ArithmeticOperator:+",
        "7:37-7:42:ArithmeticOperator:-",
    ];
    assert_eq!(left, known.map(|id| format!("{quiet}:{id}")));

    measure();
    assert_eq!(listed(), with_it);
    // Asked again, they are there.
    assert_eq!(listed(), with_it);
    measure();
    project.edit(basket, "10 + 40", "10 + 45");
    assert_eq!(listed(), without(&with_it, &[basket]));
    measure();
    project.edit(price, "n * 2", "2 * n");
    project.edit(basket, "10 + 45", "10 + 40");
    assert_eq!(listed(), without(&with_it, &[basket, price]));
    project.edit(price, "2 * n", "n * 2");

    // Where it cannot be asked again, the run has no mutants to tell of.
    for fault in [
        "fs.create_dir_all#csharp-tools.own-directory",
        "local-listener",
        "fs.read#csharp-map.read-builds.map",
        "fs.read#csharp-mutants.list",
        "fs.read#csharp-mutants.list.source",
    ] {
        measure();
        let none = listed_with(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert_eq!(none, BTreeMap::new(), "{fault}");
    }
    let copy = ".supercov/workspaces/workspace";
    let copy = project
        .root
        .join(copy)
        .join(project.root.file_name().unwrap());
    measure();
    std::fs::write(copy.join(".supercov/csharp/stamp"), "another").unwrap();
    assert_eq!(listed(), BTreeMap::new());

    // A run asked for them says why it has none.
    let faults = [
        "fs.read#csharp-mutants.list",
        "fs.read#csharp-mutants.list.source",
    ];
    for fault in faults {
        let environment = [asked[0], ("SUPERCOV_TEST_FAULT", fault)];
        let ran = project.supercov_with(&CHECKS, &environment);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{fault}: {said}");
        assert!(fired_at(&said, &fault["fs.read#".len()..]), "{said}");
    }
}

/// A library and its NUnit tests, committed: what a mutant can do to a test,
/// one method each.
fn tested(label: &str, framework: &str) -> Project {
    let project = project(
        label,
        framework,
        &[
            (
                "src/Shop/Price.cs",
                "using System;\nusing System.Threading;\n\nnamespace Shop;\n\npublic static class Price\n{\n    static readonly int Rate = 1 + 1;\n    static int seen = 0;\n\n    public static int Double(int n) => n * Rate;\n    public static int Unnoticed(int n) => n + 5;\n    public static int Sum(int n)\n    {\n        var sum = 0;\n        for (var i = 0; i < n; i++) sum += i;\n        return sum;\n    }\n    public static void Open(ManualResetEventSlim gate)\n    {\n        gate.Set();\n    }\n    public static void Leave(int n)\n    {\n        if (n < 0) Environment.FailFast(\"left\");\n    }\n    public static bool Once() => seen++ == 0;\n    public static string Name(string? name) => name ?? throw new ArgumentException(\"no name\");\n}\n",
            ),
            (
                "tests/Checks/Checks.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>FRAMEWORK</TargetFramework><IsPackable>false</IsPackable></PropertyGroup>\n  <ItemGroup>\n    <PackageReference Include=\"Microsoft.NET.Test.Sdk\" Version=\"17.12.0\" />\n    <PackageReference Include=\"NUnit\" Version=\"4.3.2\" />\n    <PackageReference Include=\"NUnit3TestAdapter\" Version=\"4.6.0\" />\n    <ProjectReference Include=\"../../src/Shop/Shop.csproj\" />\n    <Compile Include=\"../../src/Shop/Tax.cs\" Link=\"Tax.cs\" />\n  </ItemGroup>\n</Project>\n",
            ),
            (
                "src/Shop/Tax.cs",
                "namespace Shop;\n\ninternal static class Tax\n{\n    public static int Of(int n) => n / 5;\n}\n",
            ),
            (
                "tests/Checks/Program.cs",
                "using System.Threading;\nusing NUnit.Framework;\nusing Shop;\n\nnamespace Checks;\n\npublic class PriceTests\n{\n    [Test] public void Doubles() => Assert.That(Price.Double(4), Is.EqualTo(8));\n    [TestCase(1)]\n    [TestCase(2)]\n    public void Notices(int n) => Assert.That(Price.Unnoticed(n), Is.GreaterThan(-9));\n    [Test] public void Sums() => Assert.That(Price.Sum(4), Is.EqualTo(6));\n    [Test]\n    public void Opens()\n    {\n        using var gate = new ManualResetEventSlim();\n        Price.Open(gate);\n        gate.Wait();\n    }\n    [Test] public void Leaves() => Price.Leave(1);\n    [Test] public void Once() => Price.Once();\n    [Test] public void Taxes() => Assert.That(Tax.Of(10), Is.EqualTo(2));\n    [Test] public void Names() => Assert.That(Price.Name(\"a\"), Is.EqualTo(\"a\"));\n}\n",
            ),
        ],
    );
    let checks = "tests/Checks/Checks.csproj";
    project.edit(checks, "FRAMEWORK", framework);
    let shop = "src/Shop/Shop.csproj";
    let nullable = "<Nullable>enable</Nullable></PropertyGroup>";
    project.edit(shop, "</PropertyGroup>", nullable);
    project.commit("tests");
    project
}

const TESTS: [&str; 4] = ["--", "dotnet", "test", "tests/Checks"];
const PASS: [&str; 4] = ["runs", "latest", "mutants", "test"];

/// Each mutant's verdict in the latest run, without its file, and why.
fn verdicts(project: &Project) -> BTreeMap<String, (String, String)> {
    let command = ["runs", "latest", "mutants", "--json", "--limit", "0"];
    let answer = project.supercov(&command).json();
    let mutants = answer["data"]["mutants"].as_array().unwrap().iter();
    let judged = mutants.map(|mutant| {
        let id = mutant["id"].as_str().unwrap();
        let text = |name: &str| mutant["strong"][name].as_str().unwrap_or("").to_owned();
        let id = id.strip_prefix("src/Shop/Price.cs:").unwrap_or(id);
        (id.to_owned(), (text("status"), text("reason")))
    });
    judged.collect()
}

/// Each mutant is tried against the tests that reach it, all in one build.
#[test]
fn a_csharp_run_s_mutants_are_tried() {
    let Some(framework) = framework() else {
        return;
    };
    let project = tested("csharp-strong", &framework);
    project.supercov(&TESTS).succeeds();
    let pass = project.supercov(&PASS);
    let said = pass.stderr();
    assert!(said.contains("test(s) run without a mutant in"), "{said}");
    pass.succeeds();
    let judged = verdicts(&project);
    for (id, status, why) in [
        // A value that is made once, whichever test comes first.
        ("8:32-8:37:ArithmeticOperator:-", "killed", ""),
        ("11:40-11:48:ArithmeticOperator:/", "killed", ""),
        ("12:43-12:48:ArithmeticOperator:-", "survived", ""),
        (
            "16:32-16:35:UpdateOperator:--",
            "timeout",
            "a loop turned over",
        ),
        (
            "21:9-21:20:CallExpression:empty",
            "timeout",
            "Checks.PriceTests.Opens did not end in time",
        ),
        (
            "25:13-25:18:EqualityOperator:>",
            "killed",
            "the process of its tests ended: ",
        ),
        (
            "25:13-25:18:ConditionalExpression:negated",
            "killed",
            "the process of its tests ended: ",
        ),
        ("27:34-27:45:EqualityOperator:!=", "survived", ""),
        // The library's file as the tests' own project has it.
        (
            "src/Shop/Tax.cs:5:36-5:41:ArithmeticOperator:*",
            "killed",
            "",
        ),
        (
            "28:84-28:93:StringLiteral:empty",
            "survived",
            "no test evaluates it",
        ),
    ] {
        let found = judged.get(id);
        let is_it = |(is, because): &&(String, String)| is == status && because.contains(why);
        assert!(
            found.is_some_and(|it| is_it(&it)),
            "{id}: {found:?} in {judged:#?}"
        );
    }
    // Nothing is built when it is asked for again, and the same comes of it.
    project.supercov(&PASS).succeeds();
    let statuses = |judged: &BTreeMap<String, (String, String)>| {
        let own = judged
            .iter()
            .map(|(id, (status, _))| (id.clone(), status.clone()));
        own.collect::<Vec<_>>()
    };
    assert_eq!(statuses(&verdicts(&project)), statuses(&judged));

    let mutant = "src/Shop/Price.cs:12:43-12:48:ArithmeticOperator:-";
    let one = [&PASS[..], &["--mutant", mutant]].concat();
    // Where a step of the pass fails, it says which. Its mutants are errors,
    // not survivors, where only the tests of one project cannot be tried.
    for (fault, code) in [
        ("fs.read#csharp-strong.plan", 1),
        ("fs.open_with#csharp-strong.results", 1),
        ("fs.create_dir_all#csharp-strong.copy-directory.create", 2),
        ("fs.read_dir#csharp-strong.copy-directory.read", 2),
        ("fs.copy#csharp-strong.copy-directory.copy", 2),
        ("fs.create_dir_all#csharp-strong.switch.create-dir-all", 2),
        ("fs.write#csharp-strong.switch.write", 2),
        ("fs.read#csharp-strong.switch.report", 2),
        ("fs.read#csharp-strong.recorded", 2),
        ("fs.open_with#csharp-worker.start.log", 2),
        ("spawn#csharp-worker.start", 2),
    ] {
        // A run whose mutants are judged has nothing left to try.
        project.supercov(&TESTS).succeeds();
        let pass = project.supercov_with(&one, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = pass.stderr();
        let (_, name) = fault.split_once('#').unwrap();
        assert!(fired_at(&said, name), "{fault}: {said}");
        assert_eq!(pass.code(), code, "{fault}: {said}");
    }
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
    // A build that fails exits with 1 too.
    let said = project.supercov(&CHECKS).exits(1);
    contains_all(&said, &["[supercov] C# coverage: "]);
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
    let project = project(
        "csharp-own-step",
        &framework,
        &[(
            "tests/Checks/Program.cs",
            "System.IO.File.WriteAllText(\"report.txt\", $\"{System.DateTime.Now.Ticks}\");\nreturn Shop.Price.Double(2) == 4 ? 0 : 1;\n",
        )],
    );
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#csharp-project.walk.read-dir",
        "fs.read_dir#csharp-project.walk.read-dir@2",
        "fs.file_type#csharp-project.walk.file-type",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#csharp-run.create-dir-all",
        "local-listener",
        "fs.create_dir_all#csharp-tools.made-whole",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.create_dir_all#csharp-run.number.create-dir-all",
        "fs.write#csharp-run.number.write",
        "fs.rename#csharp-run.copied",
        // What is in the copy before the command runs, and after it.
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "spawn",
        "fs.copy#workspace.bring-back.copy",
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

/// Builds start Supercov's own program in the compiler's place. A run that
/// cannot find it says so before it starts anything of .NET's.
#[test]
fn a_csharp_run_that_cannot_find_its_own_program_says_so() {
    let project = Project::empty("csharp-own-program");
    let ran = project.supercov_with(
        &["--", "dotnet", "test"],
        &[("SUPERCOV_TEST_FAULT", "current-exe")],
    );
    assert_eq!(ran.code(), 1, "{}", ran.stderr());
    assert!(fired_at(&ran.stderr(), "current-exe"), "{}", ran.stderr());
    contains_all(&ran.stderr(), &["could not find Supercov's own program"]);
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
            "src/Shop/Shop.vbproj",
            "<Project />\n",
            "are F#'s or Visual Basic's",
        ),
        ("src/readme.txt", "", "no C# source files were found"),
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
        &[
            ("tests/Checks/Program.cs", "return 0;\n"),
            ("tests/Alone/Program.cs", "return 0;\n"),
            (
                "tests/Alone/Alone.csproj",
                &format!(
                    "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>{framework}</TargetFramework><OutputType>Exe</OutputType></PropertyGroup>\n</Project>\n"
                ),
            ),
        ],
    );
    for (command, named) in [
        (
            &CHECKS[..],
            "it ran none of the source files Supercov measures; no run was published",
        ),
        (
            &["--", "dotnet", "run", "--project", "tests/Alone"],
            "the command built 1 project(s), and none has source files that Supercov measures",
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

/// A file that the environment has every project import is imported still,
/// unless it is another run's own or none, and what that run set is not ours.
#[test]
fn a_project_s_own_imports_stay() {
    let Some(framework) = framework() else {
        return;
    };
    let project = project(
        "csharp-imports",
        &framework,
        &[
            (
                "tests/Checks/Program.cs",
                "#if OWN\nreturn Shop.Price.Double(2) - 4;\n#else\nreturn 3;\n#endif\n",
            ),
            (
                "own.targets",
                "<Project>\n  <PropertyGroup><DefineConstants>$(DefineConstants);OWN</DefineConstants></PropertyGroup>\n</Project>\n",
            ),
        ],
    );
    let own = project.root.join("own.targets").display().to_string();
    for (imported, code) in [(own.as_str(), 0), ("", 3), ("/gone/supercov.targets", 3)] {
        let environment = [
            ("CustomAfterMicrosoftCommonTargets", imported),
            ("SUPERCOV_CSHARP_RUN", "/gone"),
        ];
        let ran = project.supercov_with(&CHECKS, &environment);
        let said = format!("{}{}", ran.stdout(), ran.stderr());
        assert_eq!(ran.code(), code, "{imported}: {said}");
    }
}

/// A build that outlives its run is told so, and its projects are compiled by
/// the SDK's own compiler.
#[test]
fn a_build_whose_run_is_over_is_told_so() {
    use std::io::Read as _;

    let project = Project::empty("csharp-over");
    // One that listens where the run did, and has nothing to say.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = format!("{}:token", listener.local_addr().unwrap().port());
    let accepted = supercov_engine::threads::spawn(move || {
        let (mut caller, _) = listener.accept().unwrap();
        // How many texts, and each with its length: the token and two empty.
        caller.read_exact(&mut [0; 4 + 9 + 4 + 4]).unwrap();
    });
    for server in ["", "here:token", "1:token", &other] {
        let environment = [
            ("SUPERCOV_CSHARP_SERVER", server),
            ("SUPERCOV_CSHARP_ROSLYN", ""),
            ("DOTNET_HOST_PATH", ""),
        ];
        let ran = project.supercov_with(&["__csharp-library"], &environment);
        let said = ran.stdout();
        assert_eq!(ran.code(), 1, "{server}: {said}");
        assert!(
            said.contains("supercov : error SC0001: C# cannot be measured here: the run of Supercov that this build is a part of is over"),
            "{server}: {said}"
        );
    }
    accepted.join().unwrap();
    project.write("map.json", "{}");
    let map = project.root.join("map.json").display().to_string();
    let roslyn = project.root.join("roslyn").display().to_string();
    let compile = |host: &str| {
        let environment = [
            ("SUPERCOV_CSHARP_PROJECT", "Shop.csproj"),
            ("SUPERCOV_CSHARP_SERVER", ""),
            ("SUPERCOV_CSHARP_ROSLYN", &roslyn),
            ("SUPERCOV_CSHARP_MAP", &map),
            ("DOTNET_HOST_PATH", host),
        ];
        project.supercov_with(&["/noconfig"], &environment)
    };
    // Visual Studio's compiler is a program, which is not here.
    let ran = compile("");
    let said = ran.stdout();
    assert_eq!(ran.code(), 1, "{said}");
    contains_all(
        &said,
        &["error SC0002: the C# compiler could not be started"],
    );
    assert!(!project.root.join("map.json").exists());
    #[cfg(unix)]
    {
        project.write("roslyn/bincore/csc.dll", "");
        let said = compile("echo").succeeds();
        assert!(said.starts_with("exec "), "{said}");
        assert!(said.contains("csc.dll /noconfig"), "{said}");
    }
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
