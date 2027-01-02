//! A Swift command's run, from the command line: what it says, what it
//! refuses, and how it ends when a step of its own fails. Most commands here
//! run a program of the package's, which is built fastest;
//! `scripts/swift-coverage-integration.mjs` runs the test libraries.
//! Swift is not measured on Windows.
#![cfg(unix)]
mod common;

use common::{Project, contains_all};

/// Whether Swift is here. Without it the tests have nothing to run and pass,
/// unless `SUPERCOV_REQUIRE_SWIFT` says that it is to be.
fn swift_is_here() -> bool {
    let asked = std::process::Command::new("swift")
        .arg("--version")
        .output();
    let is_here = cfg!(unix) && asked.is_ok_and(|asked| asked.status.success());
    assert!(
        is_here || std::env::var_os("SUPERCOV_REQUIRE_SWIFT").is_none(),
        "SUPERCOV_REQUIRE_SWIFT is set, but `swift --version` does not work here"
    );
    is_here
}

const MANIFEST: &str = r#"// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Shop",
    targets: [
        .target(name: "Shop"),
        .executableTarget(name: "checks", dependencies: ["Shop"]),
    ]
)
"#;

const PRICE: &str = "public func double(_ n: Int) -> Int {\n    if n > 0 {\n        return n * 2\n    }\n    return 0\n}\n";

/// A library of one function, and the program that tries it, committed.
fn project(label: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    project.write("Package.swift", MANIFEST);
    project.write("Sources/Shop/Price.swift", PRICE);
    project.write(
        "Sources/checks/main.swift",
        "import Foundation\nimport Shop\n\nexit(double(2) == 4 ? 0 : 1)\n",
    );
    project.write(".gitignore", ".build/\n.supercov/\n");
    for (file, text) in files {
        project.write(file, text);
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

const CHECKS: [&str; 4] = ["--", "swift", "run", "checks"];

/// Whether the run made to fail at `place` did: a fault nothing reaches
/// would leave the run to pass for any reason.
fn fired_at(said: &str, place: &str) -> bool {
    let mut lines = said.lines();
    lines.any(|line| line.contains("test fault at") && line.contains(place))
}

/// Everything a run said.
fn all(ran: &common::Ran) -> String {
    format!("{}{}", ran.stdout(), ran.stderr())
}

/// What the latest run has to say of `line`.
fn summary(project: &Project) -> String {
    project.supercov(&["runs", "latest"]).succeeds()
}

/// What a program reached is the run's: no test library says which test it
/// was for. What the program wrote in the copy is in the project afterwards,
/// and nothing of the build is.
#[test]
fn a_swift_program_s_run_counts_as_a_whole() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-program",
        &[(
            "Sources/checks/main.swift",
            "import Foundation\nimport Shop\n\ntry \"\\(double(4))\".write(toFile: \"report.txt\", atomically: true, encoding: .utf8)\n",
        )],
    );
    let ran = project.supercov_with(&CHECKS, &[("SUPERCOV_PHASE_TIMING", "1")]);
    contains_all(
        &ran.stderr(),
        &[
            "[supercov] detected Swift; instrumenting 2 source file(s)",
            "[supercov] building the copy with probes",
            "[supercov] Swift build timings setup=",
            "early-observer=false",
            "[supercov] synced 1 file(s) the command created or changed back to the project: report.txt",
            "[supercov] Swift coverage: 0 test(s) across 2 source file(s)",
        ],
    );
    let diagnostics = ran.stderr();
    let line = diagnostics
        .lines()
        .find(|line| line.starts_with("[supercov] Swift build timings "))
        .unwrap();
    let ms = |key: &str| {
        let (_, number) = line.split_once(key).unwrap();
        number.split_once("ms").unwrap().0.parse::<f64>().unwrap()
    };
    // The total includes parallel work only once. Each printed duration
    // rounds independently to a tenth of a millisecond.
    let sum =
        ms("setup=") + ms("parallel=") + ms("rewrite=") + ms("furnish=") + ms("package-build=");
    assert!((sum - ms("total=")).abs() < 0.31, "{line}");
    assert_eq!(ms(" observer="), 0.0);
    let wait = (ms("rewriter-ready=") - ms("discovery=")).max(0.0);
    assert!((wait - ms("wait-for-rewriter=")).abs() < 0.16, "{line}");
    ran.succeeds();
    assert_eq!(project.read("report.txt"), "8");
    assert_eq!(
        project.git(&["status", "--porcelain"]).trim(),
        "?? report.txt"
    );
    contains_all(
        &summary(&project),
        &["Lines      80.00% (4/5)", "Branches   50.00% (1/2)"],
    );
    // No test of a file of its own ran, so there is no assertion to ask about.
    let asked = ["runs", "latest", "assertions", "assess", "--dry-run"];
    let asked = project.supercov(&asked).exits(0);
    assert!(asked.contains(": 0 executed statements"), "{asked}");
    // The report is a file of the package too, the next time.
    let quiet = [("SUPERCOV_PHASE_TIMING", "0")];
    project.supercov_with(&CHECKS, &quiet).succeeds();
    let again = project.supercov_with(&CHECKS, &quiet);
    assert!(!again.stderr().contains("building the copy"));
    assert!(!again.stderr().contains("Swift build timings"));
    again.succeeds();
}

/// Where nothing changed since a run that ended well, its tests are started
/// again without SwiftPM: with what they say and cover the same. SwiftPM has
/// its own way with everything else.
#[test]
fn unchanged_swift_tests_are_started_again() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-again",
        &[
            (
                "Package.swift",
                &MANIFEST.replace(
                    ".executableTarget(name: \"checks\", dependencies: [\"Shop\"])",
                    ".testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])",
                ),
            ),
            (
                "Tests/ShopTests/PriceTests.swift",
                "import Foundation\nimport Testing\nimport XCTest\n@testable import Shop\n\nfinal class PriceTests: XCTestCase {\n    func testDoubles() {\n        print(\"said by XCTest\")\n        XCTAssertEqual(double(2), 4)\n    }\n}\n\n@Test func nothingStaysNothing() {\n    FileHandle.standardError.write(Data(\"said by Swift Testing\\n\".utf8))\n    let there = ProcessInfo.processInfo.environment[\"SHOP_FILE\"].flatMap { try? String(contentsOfFile: $0, encoding: .utf8) }\n    #expect(double(0) == (there == nil ? 0 : 1))\n}\n",
            ),
        ],
    );
    std::fs::remove_file(project.root.join("Sources/checks/main.swift")).unwrap();
    let there = project.root.join(".supercov/there").display().to_string();
    let run = |command: &[&str]| {
        let command = [&["--", "swift", "test"], command].concat();
        let ran = project.supercov_with(&command, &[("SHOP_FILE", &there)]);
        let is_built = ran.stderr().contains("Build complete!");
        (ran, is_built)
    };
    let covers = || {
        let said = summary(&project);
        contains_all(&said, &["Lines      100.00%", "Branches   100.00% (2/2)"]);
    };
    run(&[]).0.succeeds();
    covers();
    let (ran, is_built) = run(&[]);
    assert!(!is_built, "{}", all(&ran));
    contains_all(
        &ran.succeeds(),
        &["said by XCTest", "said by Swift Testing"],
    );
    contains_all(&ran.stderr(), &["Swift coverage: 2 test(s)"]);
    covers();
    // One that fails then is SwiftPM's again, until all is well.
    std::fs::write(&there, "1").unwrap();
    let (ran, is_built) = run(&[]);
    assert!(!is_built, "{}", all(&ran));
    ran.exits(1);
    let (ran, is_built) = run(&[]);
    assert!(is_built, "{}", all(&ran));
    ran.exits(1);
    std::fs::remove_file(&there).unwrap();
    for (command, is) in [
        (&[][..], true),
        (&[], false),
        (&["--filter", "PriceTests"], true),
        (&["--filter", "PriceTests"], true),
        (&[], true),
        (&[], false),
    ] {
        let (ran, is_built) = run(command);
        assert_eq!(is_built, is, "{command:?}: {}", all(&ran));
        ran.succeeds();
    }
    // An edit is built once.
    project.edit("Sources/Shop/Price.swift", "n * 2", "2 * n");
    for is in [true, false] {
        let (ran, is_built) = run(&[]);
        assert_eq!(is_built, is, "{}", all(&ran));
        ran.succeeds();
        covers();
    }
}

/// A file that is edited is rewritten by what the others declare: only those
/// that declare something it may use are read again.
#[test]
fn an_edited_swift_file_is_rewritten_with_what_others_declare() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-declares",
        &[
            (
                "Sources/Shop/Order.swift",
                "precedencegroup Loose { lowerThan: LogicalDisjunctionPrecedence }\ninfix operator <+>: Loose\nfunc <+> (a: Bool, b: Bool) -> Bool { a != b }\n",
            ),
            (
                "Sources/Shop/Use.swift",
                "public func either(_ a: Bool, _ b: Bool) -> Int {\n    if a || b <+> b { return 1 }\n    return 0\n}\n",
            ),
            (
                "Sources/checks/main.swift",
                "import Shop\n\nprint(double(2), double(0), either(true, false), either(false, false))\n",
            ),
        ],
    );
    project.supercov(&CHECKS).succeeds();
    let first = summary(&project);
    let measured = |said: &str| {
        let lines = said.lines().map(str::trim_start);
        let lines =
            lines.filter(|line| line.starts_with("Lines ") || line.starts_with("Branches "));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(measured(&first).len(), 2, "{first}");
    project.edit("Sources/Shop/Use.swift", "return 0", "return 2 - 2");
    project.supercov(&CHECKS).succeeds();
    assert_eq!(measured(&summary(&project)), measured(&first));
    let copies = project.root.join(".supercov/workspaces/workspace");
    let copy = copies.join(project.root.file_name().unwrap());
    let job = copy.join(".supercov/swift/root/job.json");
    let job = std::fs::read_to_string(job).unwrap();
    let job = serde_json::from_str::<serde_json::Value>(&job).unwrap();
    let of = |named: &serde_json::Value| {
        let path = std::path::Path::new(named.as_str().unwrap());
        path.file_name().unwrap().to_str().unwrap().to_owned()
    };
    let others = job["others"].as_array().unwrap().iter().map(of);
    assert_eq!(others.collect::<Vec<_>>(), ["Order.swift"]);
    assert_eq!(of(&job["files"][0]["from"]), "Use.swift");
}

/// Two runs become one of what either reached, which is up to date for as
/// long as the code is.
#[test]
fn runs_of_two_swift_commands_add_up() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-merged",
        &[(
            "Sources/checks/main.swift",
            "import Shop\n\nprint(double(Int(CommandLine.arguments[1])!))\n",
        )],
    );
    let runs = ["2", "0"].map(|argument| {
        let command = [&CHECKS[..], &[argument]].concat();
        project.supercov(&command).succeeds();
        contains_all(&summary(&project), &["Branches   50.00% (1/2)"]);
        project.latest()
    });
    project.supercov(&["merge", &runs[0], &runs[1]]).succeeds();
    let read = summary(&project);
    contains_all(
        &read,
        &["command: supercov merge", "Branches   100.00% (2/2)"],
    );
    assert!(!read.contains("STALE"), "{read}");
    project.edit("Sources/Shop/Price.swift", "n * 2", "2 * n");
    contains_all(
        &summary(&project),
        &["[STALE: instrumented source changed]"],
    );
}

/// The command's exit code is the run's, and what ran in one that failed is
/// no evidence that anything works.
#[test]
fn a_swift_program_that_fails_proves_nothing() {
    if !swift_is_here() {
        return;
    }
    let project = project("swift-fails", &[]);
    project.edit("Sources/checks/main.swift", "== 4", "== 5");
    let said = project.supercov(&CHECKS).exits(1);
    assert!(!said.contains("no run was published"), "{said}");
    contains_all(
        &summary(&project),
        &["status: wrapped command exited 1 — coverage below is diagnostic and cannot gate"],
    );
}

/// A run that leaves branches out answers for lines as a full run does.
#[test]
fn a_swift_run_of_lines_leaves_branches_out() {
    if !swift_is_here() {
        return;
    }
    let source = "public func every(_ all: [Int?], up: Int?) -> Int {\n    guard let up, up > 0 else { return 0 }\n    var sum = 0\n    for one in all where one != nil {\n        sum += one ?? 0\n        if sum > up { break }\n    }\n    while sum > 100 || sum == 7 { sum -= 1 }\n    repeat { sum += 1 } while sum < 3\n    switch sum {\n    case 3: return up > 4 ? 1 : 2\n    default: return sum\n    }\n}\n\npublic func only(_ a: Bool) {\n    guard a else { return }\n}\n";
    let project = project(
        "swift-lines",
        &[
            ("Sources/Shop/Every.swift", source),
            (
                "Sources/checks/main.swift",
                "import Shop\n\nprint(every([1, nil], up: 5))\nonly(true)\n",
            ),
        ],
    );
    let line = |metric: &[&str], kind: &str| {
        project.supercov(&[metric, &CHECKS].concat()).succeeds();
        let read = summary(&project);
        let mut lines = read.lines().map(str::trim_start);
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

/// So many conditions that no probe can tell of all of them at once.
#[test]
fn a_decision_too_wide_keeps_its_outcome() {
    if !swift_is_here() {
        return;
    }
    let conditions = (0..25).map(|at| format!("n != {}", at + 5));
    let source = format!(
        "public func none(_ n: Int) -> Bool {{\n    if {} {{ return true }}\n    return false\n}}\n",
        conditions.collect::<Vec<_>>().join(" && ")
    );
    let project = project(
        "swift-wide",
        &[
            ("Sources/Shop/Wide.swift", &source),
            (
                "Sources/checks/main.swift",
                "import Shop\n\nprint(none(2), none(29))\n",
            ),
        ],
    );
    project.supercov(&CHECKS).succeeds();
    contains_all(
        &summary(&project),
        &["Branches   50.00% (2/4)", "nothing to measure (0/0)"],
    );
    let file = [
        "runs",
        "latest",
        "file",
        "Sources/Shop/Wide.swift",
        "--json",
    ];
    let file = project.supercov(&file).json()["data"].to_string();
    contains_all(
        &file,
        &["swift-decision-too-wide", "more than 24 conditions"],
    );
}

/// Which code of a file is compiled its target says: by the names it defines,
/// everywhere or on one system, in one configuration or with one trait; by
/// the version of the language; and by the modules there are. What is not
/// compiled is not measured, and what is not said stays as it is.
#[test]
fn only_the_code_that_is_compiled_is_measured() {
    if !swift_is_here() {
        return;
    }
    let manifest = r#"// swift-tools-version: 6.1
import PackageDescription

let package = Package(
    name: "Shop",
    traits: [
        .default(enabledTraits: ["Loud"]),
        .trait(name: "Loud", enabledTraits: ["Tall"]),
        "Tall",
        "Quiet",
    ],
    targets: [
        .target(name: "Chars"),
        .target(name: "Shop", dependencies: ["Chars"], swiftSettings: [
            .define("ALWAYS"),
            .define("HERE", .when(platforms: [.macOS, .linux])),
            .define("ELSEWHERE", .when(platforms: [.windows])),
            .define("SHIPPED", .when(configuration: .release)),
            .define("WHISPERED", .when(traits: ["Quiet"])),
            .enableUpcomingFeature("ExistentialAny"),
            .enableExperimentalFeature("Extern"),
            .unsafeFlags(["-DUNSAFE", "-Xcc", "-DNOT", "-warn-concurrency"]),
            .swiftLanguageMode(.v5),
        ]),
        .executableTarget(name: "checks", dependencies: ["Shop"]),
    ]
)
"#;
    let names = [
        ("ALWAYS", "always"),
        ("HERE", "here"),
        ("ELSEWHERE", "elsewhere"),
        ("SHIPPED", "shipped"),
        ("DEBUG", "tried"),
        ("WHISPERED", "whispered"),
        ("Loud", "loud"),
        ("Tall", "tall"),
        ("Quiet", "quiet"),
        ("UNSAFE", "unsafely"),
        ("NOT", "never"),
        ("ASKED", "asked"),
        ("swift(>=6)", "newer"),
        ("canImport(Chars)", "imports"),
        ("canImport(Nothing)", "nowhere"),
        ("hasFeature(ExistentialAny)", "featured"),
    ];
    let functions = names.map(|(when, name)| {
        format!("#if {when}\npublic func {name}() -> Int {{\n    1\n}}\n#endif\n")
    });
    let project = project(
        "swift-conditions",
        &[
            ("Package.swift", manifest),
            ("Sources/Shop/Conditions.swift", &functions.concat()),
            ("Sources/Chars/include/chars.h", "int chars(void);\n"),
            (
                "Sources/Chars/chars.c",
                "#include \"chars.h\"\nint chars(void) { return 1; }\n",
            ),
            (
                "Sources/checks/main.swift",
                "import Shop\n\nprint(double(2))\n",
            ),
        ],
    );
    let measured = |options: &[&str]| {
        // A build runs nothing: what it was of is read from a program's run.
        let options = options.join(" ");
        let script =
            format!("swift build {options} && $(swift build --show-bin-path {options})/checks");
        project.supercov(&["--", "sh", "-c", &script]).succeeds();
        let gaps = project.supercov(&[
            "runs",
            "latest",
            "file",
            "Sources/Shop/Conditions.swift",
            "--json",
            "--limit",
            "500",
        ]);
        let gaps = gaps.json()["data"].to_string();
        let found = names.map(|(_, name)| name);
        found
            .into_iter()
            .filter(|name| gaps.contains(&format!("\"{name}\"")))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        measured(&[]),
        [
            "always", "here", "tried", "loud", "tall", "unsafely", "imports", "featured"
        ]
    );
    assert_eq!(
        measured(&[
            "-c",
            "release",
            "--traits",
            "Quiet,default",
            "-Xswiftc",
            "-DASKED"
        ]),
        [
            "always",
            "here",
            "shipped",
            "whispered",
            "loud",
            "tall",
            "quiet",
            "unsafely",
            "asked",
            "imports",
            "featured"
        ]
    );
    assert_eq!(
        measured(&["--disable-default-traits", "--scratch-path=out"]),
        ["always", "here", "tried", "unsafely", "imports", "featured"]
    );
    assert_eq!(
        measured(&[
            "--enable-all-traits",
            "--build-system",
            "native",
            "-Xswiftc",
            "-D",
            "-Xswiftc",
            "ASKED"
        ]),
        [
            "always",
            "here",
            "tried",
            "whispered",
            "loud",
            "tall",
            "quiet",
            "unsafely",
            "asked",
            "imports",
            "featured"
        ]
    );
    assert_eq!(
        project.git(&["status", "--porcelain"]).trim(),
        "",
        "what a build made stays in the copy"
    );
}

/// A compiler older than Swift 6.3 does not list what it answers to `#if`,
/// and is asked for each thing: what it says is what a newer one lists.
#[test]
fn a_compiler_that_lists_nothing_is_asked() {
    if !swift_is_here() {
        return;
    }
    let names = [
        ("os(macOS) || os(Linux)", "here"),
        ("os(Windows)", "elsewhere"),
        ("arch(arm64) || arch(x86_64)", "wide"),
        ("_pointerBitWidth(_64) && _endian(little)", "usual"),
        ("_hasAtomicBitWidth(_64)", "atomic"),
        ("compiler(>=6) && swift(>=6)", "newer"),
        ("hasFeature(Macros)", "featured"),
        ("hasFeature(Nothing)", "unheard"),
        ("$Macros", "marked"),
        ("hasAttribute(main)", "attributed"),
        ("DEBUG", "tried"),
    ];
    let functions = names.map(|(when, name)| {
        format!("#if {when}\npublic func {name}() -> Int {{\n    1\n}}\n#endif\n")
    });
    let project = project(
        "swift-older",
        &[("Sources/Shop/Conditions.swift", &functions.concat())],
    );
    let old = Project::empty("swift-older-compiler");
    old.write_script(
        "swiftc",
        "#!/bin/sh\ncase \"$*\" in *-print-static-build-config*) echo \"error: unknown argument\" >&2; exit 1 ;; esac\nPATH=${PATH#*:}\nexec \"$(command -v swiftc)\" \"$@\"\n",
    );
    let path = std::env::var("PATH").unwrap();
    let older = format!("{}:{path}", old.root.display());
    let measured = |path: &str| {
        project.supercov_with(&CHECKS, &[("PATH", path)]).succeeds();
        let gaps = project.supercov(&[
            "runs",
            "latest",
            "file",
            "Sources/Shop/Conditions.swift",
            "--json",
        ]);
        let gaps = gaps.json()["data"].to_string();
        let found = names.map(|(_, name)| name).into_iter();
        let found = found.filter(|name| gaps.contains(&format!("\"{name}\"")));
        found.collect::<Vec<_>>()
    };
    let expected = [
        "here",
        "wide",
        "usual",
        "atomic",
        "newer",
        "featured",
        "marked",
        "attributed",
        "tried",
    ];
    assert_eq!(measured(&older), expected);
    // The sources ask for one more thing now.
    project.edit("Sources/Shop/Conditions.swift", "Nothing", "Actors");
    let more = measured(&older);
    assert!(more.contains(&"unheard"), "{more:?}");
    // What it is asked with cannot be written.
    project.edit("Sources/Shop/Conditions.swift", "Actors", "Nothing");
    let ran = project.supercov_with(
        &CHECKS,
        &[
            ("PATH", &older),
            ("SUPERCOV_TEST_FAULT", "fs.write#swift-facts.questions"),
        ],
    );
    let said = all(&ran);
    assert!(fired_at(&said, "swift-facts.questions"), "{said}");
    contains_all(&said, &["is built as it is, and not measured: "]);
    assert_eq!(measured(&path), expected);
}

/// A package below the project's root is found where the command looks for
/// it, and one the command makes elsewhere is left alone.
#[test]
fn a_package_is_measured_where_the_command_finds_it() {
    if !swift_is_here() {
        return;
    }
    let project = Project::empty("swift-below");
    for (directory, name) in [("one", "One"), ("two", "Two")] {
        project.write(
            &format!("{directory}/Package.swift"),
            &format!("// swift-tools-version: 6.0\nimport PackageDescription\n\nlet package = Package(name: \"{name}\", targets: [.executableTarget(name: \"{directory}\")])\n"),
        );
        project.write(
            &format!("{directory}/Sources/{directory}/main.swift"),
            "print(\"here\")\n",
        );
    }
    let outside = Project::empty("swift-outside");
    outside.write("Package.swift", "// swift-tools-version: 6.0\nimport PackageDescription\n\nlet package = Package(name: \"Out\", targets: [.executableTarget(name: \"out\")])\n");
    outside.write("Sources/out/main.swift", "print(\"outside\")\n");
    let script = format!(
        "set -e\n(cd one/Sources && swift run one)\nswift build --package-path two\ntwo/.build/debug/two\nswift run --package-path {}\nswift --version\nif swift test; then exit 1; fi\n",
        outside.root.display()
    );
    project.git(&["init", "-q"]);
    project.commit("fixture");
    let ran = project.supercov(&["--", "sh", "-c", &script]);
    let said = all(&ran);
    ran.succeeds();
    contains_all(&said, &["here", "outside", "across 2 source file(s)"]);
    contains_all(&summary(&project), &["Lines      100.00% (2/2)"]);
    // What one package's build wrote is taken back before another's.
    let fault = [("SUPERCOV_TEST_FAULT", "fs.copy#swift-build.claim")];
    let ran = project.supercov_with(&["--", "sh", "-c", &script], &fault);
    assert!(fired_at(&all(&ran), "swift-build.claim"), "{}", all(&ran));
    assert!(!outside.root.join(".supercov-swift").exists());
}

/// What the compiler refuses of the probes is taken out again and named, and
/// that is remembered for as long as the file is the same.
#[test]
fn a_probe_that_the_compiler_refuses_is_left_out() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-refused",
        &[
            (
                "Sources/Shop/Table.swift",
                "@resultBuilder public enum Rows {\n    public static func buildBlock(_ rows: [String]...) -> [String] { rows.flatMap { $0 } }\n    public static func buildExpression(_ row: String) -> [String] { [row] }\n    public static func buildArray(_ rows: [[String]]) -> [String] { rows.flatMap { $0 } }\n}\n\npublic func table(@Rows _ rows: () -> [String]) -> [String] { rows() }\n\npublic func names(_ all: [String]) -> [String] {\n    table {\n        \"names\"\n        for name in all {\n            name\n        }\n    }\n}\n",
            ),
            (
                "Sources/checks/main.swift",
                "import Shop\n\nprint(names([\"a\"]).count + double(1))\n",
            ),
        ],
    );
    let ran = project.supercov(&CHECKS);
    let said = all(&ran);
    ran.succeeds();
    assert!(said.contains("4\n"), "{said}");
    let limits = || {
        let file = project.supercov(&[
            "runs",
            "latest",
            "file",
            "Sources/Shop/Table.swift",
            "--json",
            "--limit",
            "500",
        ]);
        file.json()["data"]["gapLines"].to_string()
    };
    let first = limits();
    contains_all(&first, &["swift-unprobed", "\"line\":12"]);
    // A change of another file builds with what was learned of this one.
    project.edit("Sources/Shop/Price.swift", "n * 2", "2 * n");
    project.supercov(&CHECKS).succeeds();
    assert_eq!(limits(), first);
    // Another text is asked about anew.
    project.edit("Sources/Shop/Table.swift", "        \"names\"\n", "");
    project.supercov(&CHECKS).succeeds();
    contains_all(&limits(), &["swift-unprobed", "\"line\":11"]);
}

/// A function is at the line that declares it, as in every other report, and
/// not at that of an attribute above it.
#[test]
fn a_function_is_where_it_is_declared() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-attributes",
        &[(
            "Sources/Shop/Old.swift",
            "@available(*, deprecated)\n@inlinable\npublic func old() -> Int {\n    1\n}\n",
        )],
    );
    project.supercov(&CHECKS).succeeds();
    let report = ["runs", "report", "--format", "lcov", "--output", "out.info"];
    project.supercov(&report).succeeds();
    let report = std::fs::read_to_string(project.root.join("out.info")).unwrap();
    contains_all(&report, &["FN:3,old\n", "DA:3,0\nDA:4,0\n"]);
    assert!(!report.contains("DA:1,0\nDA:2,0"), "{report}");
}

/// Each step of a run failing alone ends the run saying so. The next run is
/// clean.
#[test]
fn a_swift_run_whose_own_step_fails_says_so() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-own-step",
        &[(
            "Sources/checks/main.swift",
            "import Foundation\nimport Shop\n\ntry \"\\(Date())\".write(toFile: \"report.txt\", atomically: true, encoding: .utf8)\nexit(double(2) == 4 ? 0 : 1)\n",
        )],
    );
    project.supercov(&CHECKS).succeeds();
    for fault in [
        "fs.canonicalize@1",
        "fs.create_dir_all@1",
        "fs.create_dir_all#lifecycle.recover-abandoned-runs",
        "fs.read_dir#swift-project.walk.read-dir",
        "fs.file_type#swift-project.walk.file-type",
        "fs.read#source-capture.capture.read",
        "fs.open#integrity.digest-paths",
        "fs.read_dir#workspace.recover-cached-workspace",
        "fs.create_dir_all#workspace.walk.create-dir-all",
        "fs.rename#swift-run.copied",
        "fs.read_dir#workspace.walk-output-files.read-dir",
        "spawn",
        "fs.copy#workspace.bring-back.copy",
        "fs.read#swift-map.measured",
        "fs.read_dir#swift-evidence.read-dir",
        "report-request",
        "fs.create_dir_all#evidence-archive.write-entries.create-dir-all",
        "fs.create_dir_all#lifecycle.publish-run-with-fault.create-dir-all",
        "fs.create_dir_all#swift-run.finalize-published-run",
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
    // Where Supercov's part is written, it is there from the runs before.
    let fresh = common::Project::empty("swift-own-home");
    fresh.write("Package.swift", MANIFEST);
    fresh.write("Sources/Shop/Price.swift", PRICE);
    let fault = "fs.write#swift-tools.home";
    let ran = fresh.supercov_with(&CHECKS, &[("SUPERCOV_TEST_FAULT", fault)]);
    assert!(fired_at(&ran.stderr(), "swift-tools.home"));
    ran.exits(1);
    project.supercov(&CHECKS).succeeds();
}

/// Where a package cannot be readied it is built as it is, which the run
/// says, and nothing was measured.
#[test]
fn a_package_that_cannot_be_readied_is_built_as_it_is() {
    if !swift_is_here() {
        return;
    }
    let project = project("swift-unready", &[]);
    let run = |fault: &str| {
        let ran = project.supercov_with(&CHECKS, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = all(&ran);
        let place = fault.split(['#', '@']).nth(1).unwrap();
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert_eq!(ran.code(), 1, "{fault}: {said}");
        said
    };
    // A compiler that does not list what it answers to `#if` is asked by what
    // the two source files have, and those reads may fail.
    let lists = std::process::Command::new("swiftc")
        .args(["-frontend", "-print-static-build-config"])
        .output()
        .unwrap();
    let lists = lists.status.success();
    let source = if lists { 2 } else { 4 };
    for fault in [
        "fs.read#swift-build.bytes",
        &format!("fs.read#swift-build.bytes@{source}"),
        &format!("fs.read#swift-build.bytes@{}", source + 2),
        "fs.read#swift-build.rewritten",
        "fs.create_dir_all#swift-build.write",
        "fs.create_dir_all#swift-build.write@2",
        "fs.create_dir_all#swift-build.write@3",
        "fs.create_dir_all#swift-build.write@4",
        // The manifest as it was, and with Supercov's part in it.
        "fs.create_dir_all#swift-build.write@11",
        "fs.create_dir_all#swift-build.write@12",
        // The toolchain, and a question about the package.
        "spawn#swift-tools.run@1",
        "spawn#swift-tools.run@3",
        "spawn#swift-build.build",
    ] {
        let said = run(fault);
        contains_all(
            &said,
            &[
                "[supercov] this is built as it is, and not measured: ",
                "Build ",
                "no run was published",
            ],
        );
        assert!(!said.contains("panicked at"), "{fault}: {said}");
        // What was rewritten and put back is not the command's.
        assert!(!said.contains("back to the project"), "{fault}: {said}");
    }
    // The rewriter is there from the runs before, unless it was cleared.
    let caches = std::fs::read_dir(project.root.join(".supercov/cache/swift")).unwrap();
    let kept = caches.flat_map(|cache| std::fs::read_dir(cache.unwrap().path()).unwrap());
    let kept = kept.map(|entry| entry.unwrap().path());
    kept.filter(|path| path.join("rewriter").is_file())
        .for_each(|path| std::fs::remove_dir_all(path).unwrap());
    let said = run("spawn#swift-tools.rewriter");
    let why = "Supercov's part cannot be built with this Swift (";
    assert!(said.contains(why), "{said}");
    project.supercov(&CHECKS).succeeds();
    // A package that a command changed is described anew by the next one, and
    // from its manifest as the project has it.
    let fault = "fs.create_dir_all#swift-build.write";
    let twice = format!(
        "swift run checks && touch Sources/Shop/New.swift && SUPERCOV_TEST_FAULT={fault} swift run checks"
    );
    let said = all(&project.supercov(&["--", "sh", "-c", &twice]));
    assert!(fired_at(&said, "swift-build.write"), "{said}");
    contains_all(&said, &["/Package.swift: injected fault"]);
    // A build that fails at no place in the source is not a probe's doing.
    project.write(
        "Sources/Shop/Gone.swift",
        "@_silgen_name(\"nowhere_to_be_found\") func gone() -> Int\npublic func calls() -> Int { gone() }\n",
    );
    let ran = project.supercov(&CHECKS);
    assert_ne!(ran.code(), 0);
    assert!(all(&ran).contains("nowhere_to_be_found"), "{}", all(&ran));
}

/// A run refuses source roots that name nothing, lead elsewhere or are links,
/// and a limit that is no number, before it runs anything.
#[test]
fn a_swift_run_refuses_what_it_cannot_use() {
    if !swift_is_here() {
        return;
    }
    let project = project("swift-refuses", &[]);
    let outside = Project::empty("swift-elsewhere");
    let outside = format!("Sources,{}", outside.root.display());
    std::os::unix::fs::symlink("Sources", project.root.join("linked")).unwrap();
    let cases = [
        ("SUPERCOV_SOURCE_ROOTS", "missing", "missing"),
        ("SUPERCOV_SOURCE_ROOTS", "../elsewhere", "elsewhere"),
        ("SUPERCOV_SOURCE_ROOTS", &outside, "outside the project"),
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
    // One that names a part measures that part, and one that has none of the
    // source is refused once the command has run.
    let roots = |roots: &str| project.supercov_with(&CHECKS, &[("SUPERCOV_SOURCE_ROOTS", roots)]);
    let ran = roots("Sources/Shop");
    let said = ran.stderr();
    ran.succeeds();
    assert!(said.contains("across 1 source file(s)"), "{said}");
    project.write("notes/readme.txt", "none");
    let ran = roots("notes");
    let said = ran.stderr();
    assert_eq!(ran.code(), 1, "{said}");
    assert!(said.contains("notes"), "{said}");
}

/// What is not measured is said before anything runs, and is no Swift's
/// where there is none.
#[test]
fn a_swift_package_without_source_of_its_own_says_so() {
    for files in [
        &["Tests/ShopTests/A.swift"][..],
        &["Plugins/Make/A.swift", "Snippets/A.swift"],
        &["Examples/One/A.swift", "Sources/readme.txt"],
    ] {
        let project = Project::empty("swift-none");
        project.write("Package.swift", MANIFEST);
        // A run whose process died before it cleaned up.
        let root = project.root.display().to_string();
        let abandoned = "2026-01-01T00-00-00-000Z";
        project.write(&format!(".supercov/work/{abandoned}/note"), "");
        let state = supercov_engine::lifecycle::RunState {
            id: abandoned.into(),
            pid: u32::MAX,
            root: root.clone(),
            workspace: root,
            started_at: "start".into(),
            updated_at: "update".into(),
            status: supercov_engine::lifecycle::RunStateStatus::Testing,
            signal: None,
            error: None,
        };
        supercov_engine::lifecycle::write_run_state(&project.root, &state).unwrap();
        for file in files {
            project.write(file, "let a = 1\n");
        }
        let ran = project.supercov(&["--", "swift", "test"]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{said}");
        let named = if cfg!(windows) {
            "not on Windows yet"
        } else {
            "no Swift source files were found to measure"
        };
        assert!(said.contains(named), "{said}");
        let recovered = format!("recovered abandoned run(s): {abandoned}");
        assert!(cfg!(windows) || said.contains(&recovered), "{said}");
    }
}

/// A command that builds no package, or runs none of the measured source, has
/// nothing to publish.
#[test]
fn a_swift_command_that_runs_no_source_publishes_nothing() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-nothing",
        &[
            (
                "Examples/One/Package.swift",
                "// swift-tools-version: 6.0\nimport PackageDescription\n\nlet package = Package(name: \"Tools\", targets: [.executableTarget(name: \"one\")])\n",
            ),
            ("Examples/One/Sources/one/main.swift", "print(1)\n"),
        ],
    );
    for (command, named) in [
        (
            &["--", "swift", "build"][..],
            "it ran none of the source files Supercov measures; no run was published",
        ),
        (
            &["--", "swift", "run", "--package-path", "Examples/One"],
            "the command built a Swift package that has no source files Supercov measures",
        ),
        (
            &["--", "swift", "--version"],
            "Supercov measured no build of a Swift package or an Xcode project in its copy",
        ),
        (
            &["--", "swift", "test"],
            "before any test reported an outcome",
        ),
    ] {
        let ran = project.supercov(command);
        let said = all(&ran);
        assert_eq!(ran.code(), 1, "{command:?}: {said}");
        assert!(said.contains(named), "{command:?}: {said}");
    }
}

/// A query recomputes what a run was of to judge whether it is current. Where
/// it cannot, the run reads as stale.
#[test]
fn a_swift_run_whose_inputs_cannot_be_read_again_is_stale() {
    if !swift_is_here() {
        return;
    }
    let project = project("swift-stale", &[]);
    project.supercov(&CHECKS).succeeds();
    let read = |environment: &[(&str, &str)]| {
        all(&project.supercov_with(&["runs", "latest"], environment))
    };
    assert!(!read(&[]).contains("stale run"));
    for (fault, place) in [
        (
            "fs.canonicalize#swift-run.current-swift-integrity",
            "swift-run.current-swift-integrity",
        ),
        (
            "fs.read_dir#swift-project.walk.read-dir",
            "swift-project.walk.read-dir",
        ),
        ("fs.open#integrity.digest-paths", "integrity.digest-paths"),
    ] {
        let said = read(&[("SUPERCOV_TEST_FAULT", fault)]);
        assert!(fired_at(&said, place), "{fault}: {said}");
        assert!(said.contains("stale run"), "{fault}: {said}");
    }
    project.edit("Sources/Shop/Price.swift", "n * 2", "n + n");
    assert!(read(&[]).contains("stale run"));
}

/// A run in the command of another has its own copy and its own `swift`.
#[test]
fn a_swift_run_within_another_is_its_own() {
    if !swift_is_here() {
        return;
    }
    let (outer, inner) = (project("swift-outer", &[]), project("swift-inner", &[]));
    let script = format!(
        "set -e\n(cd {} && {} -- swift run checks)\nswift run checks\n",
        inner.root.display(),
        env!("CARGO_BIN_EXE_supercov")
    );
    outer.write("both.sh", &script);
    outer.supercov(&["--", "sh", "both.sh"]).succeeds();
    for project in [&outer, &inner] {
        contains_all(&summary(project), &["Branches   50.00% (2/4)"]);
    }
}

/// Where no `swift` is on the path the command says so itself.
#[cfg(unix)]
#[test]
fn a_machine_without_swift_says_so() {
    let project = project("swift-missing", &[]);
    let ran = project.supercov_with(&CHECKS, &[("PATH", "/nowhere")]);
    let said = all(&ran);
    assert_ne!(ran.code(), 0, "{said}");
    contains_all(&said, &["swift", "no run was published"]);
}

/// Ctrl-C ends the run as the signal does, and leaves none behind.
#[cfg(unix)]
#[test]
fn ctrl_c_during_a_swift_run_publishes_nothing() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-interrupt",
        &[(
            "Sources/checks/main.swift",
            "import Foundation\nimport Shop\n\nFileHandle.standardOutput.write(Data(\"\\(double(4)) waiting now\\n\".utf8))\nsleep(60)\n",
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

/// How the latest run's mutants fared, each as `line name: status`, in the
/// order of the code.
fn fared(project: &Project) -> Vec<String> {
    let listed = project.supercov(&["runs", "latest", "mutants", "--limit", "0", "--json"]);
    let listed = listed.json();
    let mutants = listed["data"]["mutants"].as_array().unwrap().iter();
    let mut found = mutants
        .map(|mutant| {
            let line = mutant["span"]["start"][0].as_u64().unwrap();
            let name = mutant["mutator"].as_str().unwrap().to_owned();
            let status = mutant["strong"]["status"].as_str().unwrap_or("none");
            (line, name, status.to_owned())
        })
        .collect::<Vec<_>>();
    found.sort();
    let found = found.into_iter();
    found
        .map(|(line, name, status)| format!("{line} {name}: {status}"))
        .collect()
}

const TESTED: &str = r#"// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Stock",
    targets: [
        .target(name: "Stock"),
        .testTarget(name: "StockTests", dependencies: ["Stock"], swiftSettings: [.swiftLanguageMode(.v5)]),
        .testTarget(name: "More-Tests", dependencies: ["Stock"], swiftSettings: [.swiftLanguageMode(.v5)]),
    ]
)
"#;

/// SwiftPM can reuse a caller containing the previous implementation even
/// after recompiling the library where the function was edited.
#[test]
fn swift_tests_see_an_edit_to_a_body_compiled_into_the_caller() {
    if !swift_is_here() {
        return;
    }
    let source = "Sources/Stock/Item.swift";
    let project = project(
        "swift-client-edit",
        &[
            ("Package.swift", TESTED),
            (
                source,
                "@_alwaysEmitIntoClient public func value() -> Int { 1 }\n",
            ),
            (
                "Tests/StockTests/ItemTests.swift",
                "import Stock\nimport XCTest\nfinal class ItemTests: XCTestCase {\n    func testValue() { XCTAssertEqual(Stock.value(), 1) }\n}\n",
            ),
            ("Tests/More-Tests/More.swift", ""),
        ],
    );
    let run = || project.supercov(&["--", "swift", "test"]);
    run().succeeds();
    let again = run();
    again.succeeds();
    assert!(
        !again.stderr().contains("Build complete!"),
        "{}",
        all(&again)
    );
    project.edit(source, "{ 1 }", "{ 2 }");
    contains_all(&run().exits(1), &["testValue", "XCTAssertEqual failed"]);
    project.edit(source, "{ 2 }", "{ 1 }");
    run().succeeds();
}

/// A file filter is for the build with mutants only. Switching files on the
/// next pass must also rebuild callers of code emitted into their module.
#[test]
fn a_swift_mutation_build_changes_only_the_planned_files() {
    if !swift_is_here() {
        return;
    }
    let first = "Sources/Stock/First.swift";
    let second = "Sources/Stock/Second.swift";
    let yes = "@_alwaysEmitIntoClient public func yes() -> Bool { true }\n";
    let no = "@_alwaysEmitIntoClient public func no() -> Bool { false }\n";
    let project = project(
        "swift-files",
        &[
            ("Package.swift", TESTED),
            (first, yes),
            (second, no),
            (
                "Tests/StockTests/StockTests.swift",
                "import Stock\nimport XCTest\nfinal class Both: XCTestCase {\nfunc testBoth() { XCTAssertTrue(yes()); XCTAssertFalse(no()) }\n}\n",
            ),
            ("Tests/More-Tests/More.swift", ""),
        ],
    );
    let copies = project.root.join(".supercov/workspaces/workspace");
    let copy = copies.join(project.root.file_name().unwrap());
    for (selected, other, original) in [(first, second, no), (second, first, yes)] {
        project
            .supercov(&["mutants", "--file", selected, "--", "swift", "test"])
            .succeeds();
        let authored = std::fs::read_to_string(copy.join(other)).unwrap();
        assert_eq!(authored, original);
        let rewritten = std::fs::read_to_string(copy.join(selected)).unwrap();
        assert!(rewritten.contains("__sc_m("), "{rewritten}");
        let listed = project.supercov(&["runs", "latest", "mutants", "--limit", "0", "--json"]);
        let listed = listed.json();
        let rows = listed["data"]["mutants"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let row = rows.iter().find(|row| row["file"] == selected).unwrap();
        assert_eq!(row["strong"]["status"], "killed", "{listed}");
    }
}

/// Every way a mutant can fare: noticed by a test of either library, by a
/// crash, by never ending, or only by the command as a whole; refused by the
/// compiler; and missed.
#[test]
fn a_swift_package_s_mutants_are_judged_by_its_tests() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-mutants",
        &[
            ("Package.swift", TESTED),
            ("Sources/checks/main.swift", ""),
            ("Sources/Shop/Price.swift", ""),
            (
                "Sources/Stock/Stock.swift",
                r#"import Dispatch

public func larger(_ a: Int, _ b: Int) -> Int {
    a > b ? a : b
}
public func last(_ values: [Int]) -> Int {
    values[values.count - 1]
}
public func rounds(_ n: Int) -> Int {
    var at = 0
    while at != n { at = at + 1 }
    return at
}
public func greeting(_ name: String) -> String {
    "hi " + name
}
public func unused() -> Bool {
    true
}
public func inTime(_ n: Int, _ tell: @escaping @Sendable (Bool) -> Void) {
    DispatchQueue.global().async { tell(n > 2) }
}
public func ready() -> Bool {
    true
}
public func fresh() -> Bool {
    true
}
public func even(_ n: Int) -> Bool {
    n % 2 == 0
}
public func rare() -> Bool {
    true
}
"#,
            ),
            (
                "Tests/StockTests/StockTests.swift",
                r#"import Testing
import XCTest
@testable import Stock

final class StockTests: XCTestCase {
    static var isReady = false
    func testAFirst() { Self.isReady = true }
    func testBReady() { XCTAssertTrue(Self.isReady && ready()) }
    func testLast() { XCTAssertEqual(last([1, 2]), 2) }
    // Give the other test of last a chance to fail first. Both
    // selections also run a test that uses ready without checking it.
    func testLastOfOne() {
        Thread.sleep(forTimeInterval: 0.6)
        XCTAssertEqual(last([1]), 1)
        _ = ready()
    }
    func testRead() { _ = ready() }
    // Coverage names this test. It skips both runs with the switches
    // present, so neither of them can use it to judge the change.
    func testRare() throws {
        if ProcessInfo.processInfo.environment["PASS"] != "" {
            throw XCTSkip("Only the initial run checks this value")
        }
        XCTAssertTrue(rare())
    }
    func testRounds() { XCTAssertEqual(rounds(3), 3) }
    func testInTime() {
        let told = expectation(description: "told")
        inTime(3) { if $0 { told.fulfill() } }
        wait(for: [told], timeout: 1)
    }
}

var isWarm = false
final class AFreshTests: XCTestCase {
    func testWarms() { isWarm = fresh() }
}
final class BFreshTests: XCTestCase {
    func testCools() { isWarm = false }
}
final class CFreshTests: XCTestCase {
    func testIsFresh() { XCTAssertTrue(fresh() && !isWarm) }
}

@Suite struct Larger {
    @Test func ofTwo() { #expect(larger(2, 1) == 2) }
    @Test func ofOthers() { #expect(larger(1, 2) == 2) }
    @Test func greets() { #expect(greeting("you") == "hi you") }
}
"#,
            ),
            (
                "Tests/More-Tests/More.swift",
                "import Testing\n@testable import Stock\n\n@Test func isEven() { #expect(even(4)) }\n",
            ),
        ],
    );
    // What the first time decided the second leaves as it is.
    let command = "export PASS=$SUPERCOV_SWIFT_PASS; swift test && swift test --filter StockTests";
    let twice = ["mutants", "--", "sh", "-c", command];
    let said = project.supercov(&twice).succeeds();
    contains_all(&said, &["mutation score 71.4%", "unviable      1"]);
    assert_eq!(
        fared(&project),
        [
            "4 ConditionalBoundaryReplacement: survived",
            "4 RelationalOperatorReplacement: killed",
            "4 SwapTernary: killed",
            "7 ArithmeticOperatorReplacement: killed",
            "11 ArithmeticOperatorReplacement: timeout",
            "11 RelationalOperatorReplacement: killed",
            "15 ArithmeticOperatorReplacement: unviable",
            "18 SwapBooleanLiteral: no-coverage",
            "21 ConditionalBoundaryReplacement: survived",
            "21 RelationalOperatorReplacement: killed",
            "21 RemoveSideEffects: killed",
            "24 SwapBooleanLiteral: killed",
            "27 SwapBooleanLiteral: killed",
            "30 RelationalOperatorReplacement: killed",
            "33 SwapBooleanLiteral: survived",
        ]
    );
    let summary = summary(&project);
    contains_all(&summary, &["weak score — ", "mutation score 71.4%"]);
    // One that a crash showed names the test that ran.
    let last = project.supercov(&["runs", "latest", "mutants", "--limit", "0", "--json"]);
    let last = last.json()["data"]["mutants"].to_string();
    contains_all(
        &last,
        &[
            "StockTests/testLast",
            "the compiler refused it: ",
            "no test reached it when the tests ran for this pass",
        ],
    );
}

/// Swift Testing can run tests together. One pass then need not expose
/// the change. Nor is one failure on a later pass enough to convict it.
#[test]
fn a_swift_testing_group_that_passes_once_gets_another_turn() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-group-replay",
        &[
            (
                "Package.swift",
                r#"// swift-tools-version: 6.0
import PackageDescription
let package = Package(name: "Shop", targets: [.target(name: "Shop"), .testTarget(name: "ShopTests", dependencies: ["Shop"])])
"#,
            ),
            ("Sources/checks/main.swift", ""),
            (
                "Sources/Shop/Price.swift",
                r#"public func first(_ n: Int) -> Bool { n == 1 }
public func other(_ n: Int) -> Bool { n == 2 }
public func serial(_ n: Int) -> Bool { n == 3 }
public func guarded(_ n: Int) -> Int { guard n == 1 else { return 0 }; return n }
public func shared(_ n: Int) -> Int { guard n == 4 else { return 0 }; return n }
public func retried(_ n: Int) -> Int { guard n == 5 else { return 0 }; return n }
public func caught(_ n: Int) -> Int { guard n == 6 else { return 0 }; return n }
public func ignored(_ n: Int) -> Int { guard n == 7 else { return 0 }; return n }
public func advances() -> Bool { true }
public func complete(_ callback: () -> Void) { callback() }
public func catchesUp() -> Bool { true }
public func hasNext() -> Bool { true }
public func respondsOnTime() -> Bool { true }
public func inStock() -> Bool { true }
"#,
            ),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import Foundation
import Testing
import XCTest
import Shop

func attempts(_ name: String) throws -> Int {
    let path = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]!).appendingPathComponent(name)
    let text = (try? String(contentsOf: path, encoding: .utf8)) ?? ""
    try (text + "x").write(to: path, atomically: true, encoding: .utf8)
    return text.count + 1
}

// The two cases mask the guard failure when run in order. The
// ordinary expression in serial should still need just one run.
final class SerialTests: XCTestCase {
    nonisolated(unsafe) static var ready = false
    func testOne() throws {
        XCTAssertEqual(caught(6), 6)
        _ = guarded(2)
        _ = shared(4)
        if ignored(7) == 0 { _ = try attempts("one") }
        // The first selection fails just once in a different case.
        // Its passing retry must still check the other case on its own.
        if retried(2) == 2 { XCTAssertGreaterThan(try attempts("retry"), 1) }
        Self.ready = true
        if !serial(3) { _ = try attempts("serial") }
    }
    func testTwo() throws {
        XCTAssertNotEqual(serial(3), serial(4))
        if ignored(7) == 0 { _ = try attempts("two") }
        if guarded(2) == 2 && !Self.ready {
            _ = try attempts("guarded")
            XCTFail("the guard let a bad input through")
        }
        if retried(2) == 2 && !Self.ready { XCTFail("should not survive a retry") }
    }
}

// XCTest runs the slow case first. Repeating the same selection
// would always hide the assertion behind a timeout.
final class ProgressTests: XCTestCase {
    func testBlocks() throws {
        if !advances() {
            _ = try attempts("blocked")
            Thread.sleep(forTimeInterval: 60)
        }
        if !catchesUp(), try attempts("second") == 1 { Thread.sleep(forTimeInterval: 60) }
        Thread.sleep(forTimeInterval: 0.1)
    }
    func testChecksProgress() throws {
        if !advances() { _ = try attempts("progress") }
        if !catchesUp() { _ = try attempts("inconclusive") }
        XCTAssertTrue(advances())
    }
}

// The quickest case itself hangs, even in isolation. The other case
// checks the same change without consuming the whole sequence.
final class SequenceTests: XCTestCase {
    func testAll() throws {
        if !hasNext() {
            _ = try attempts("all")
            Thread.sleep(forTimeInterval: 60)
        }
    }
    func testFirst() throws {
        // Slower than the 50 ms cutoff for larger selections.
        Thread.sleep(forTimeInterval: 0.125)
        if !hasNext() { _ = try attempts("firstItem") }
        XCTAssertTrue(hasNext())
    }

    // The failed assertion occurs just once. A timeout on the
    // isolated retry cannot confirm it. All later tries pass.
    func testResponse() throws {
        if !respondsOnTime() {
            let n = try attempts("response")
            if n == 2 { Thread.sleep(forTimeInterval: 60) }
            XCTAssertGreaterThan(n, 1)
        }
    }
}

// The selected case exits before finishing. Only the full command
// reaches the check, and that command hangs just once with the edit.
final class StockTests: XCTestCase {
    nonisolated(unsafe) static var ready = false
    func testA() { Self.ready = true }
    func testAvailable() throws {
        if !inStock() {
            if !Self.ready { exit(0) }
            if try attempts("whole") == 1 { Thread.sleep(forTimeInterval: 60) }
        }
    }
}

// The callback runs during coverage. This one test misses the call on
// the next run, when the mutation switches are in place but off.
@Test func checksCompletion() throws {
    if try attempts("callback") == 2 { return }
    var called = false
    complete { called = true }
    #expect(called)
}

@Test func ignoresCompletion() { complete {} }

@Test func reachesBoth() {
    _ = shared(4)
    #expect(first(1) != first(2))
    #expect(other(1) != other(2))
}

@Test func checksBoth() throws {
    _ = shared(4)
    if !first(1) { let n = try attempts("first"); #expect(n == 1) }
    if !other(2) { let n = try attempts("other"); #expect(n != 2) }
}
"#,
            ),
        ],
    );
    let tries = Project::empty("swift-group-tries");
    let path = tries.root.display().to_string();
    project
        .supercov_with(&["mutants", "--", "swift", "test"], &[("TRIES", &path)])
        .succeeds();
    assert_eq!(
        fared(&project),
        [
            "1 RelationalOperatorReplacement: killed",
            "2 RelationalOperatorReplacement: survived",
            "3 RelationalOperatorReplacement: survived",
            "4 RelationalOperatorReplacement: killed",
            "5 RelationalOperatorReplacement: survived",
            "6 RelationalOperatorReplacement: killed",
            "7 RelationalOperatorReplacement: killed",
            "8 RelationalOperatorReplacement: survived",
            "9 SwapBooleanLiteral: killed",
            "10 RemoveSideEffects: killed",
            "11 SwapBooleanLiteral: survived",
            "12 SwapBooleanLiteral: killed",
            "13 SwapBooleanLiteral: survived",
            "14 SwapBooleanLiteral: survived",
        ]
    );
    assert_eq!(std::fs::read(tries.root.join("whole")).unwrap(), b"xx");
    // The isolated assertion decides the edit before another full timeout.
    assert_eq!(std::fs::read(tries.root.join("blocked")).unwrap(), b"x");
    assert!(std::fs::read(tries.root.join("progress")).unwrap().len() >= 5);
    assert!(std::fs::read(tries.root.join("firstItem")).unwrap().len() >= 5);
    assert!(std::fs::read(tries.root.join("response")).unwrap().len() >= 5);
    // A passing case on its own still leaves the whole group to retry.
    // The blocking case runs in both groups and once alone. The other
    // case runs alone and in the second group.
    assert_eq!(std::fs::read(tries.root.join("second")).unwrap(), b"xxx");
    assert_eq!(
        std::fs::read(tries.root.join("inconclusive")).unwrap(),
        b"xx"
    );
    // Both cases pass with the last guard reversed. Each must run in
    // the group and on its own, whichever test the plan puts first.
    for name in ["one", "two"] {
        assert_eq!(std::fs::read(tries.root.join(name)).unwrap(), b"xx");
    }
    assert!(std::fs::read(tries.root.join("guarded")).unwrap().len() >= 5);
    assert_eq!(std::fs::read(tries.root.join("serial")).unwrap(), b"x");
    for name in ["first", "other"] {
        assert!(std::fs::read(tries.root.join(name)).unwrap().len() >= 5);
    }
}

/// A test that fails now and then notices nothing by it, and what it does
/// notice has to come back every time. A pass that a step of its own fails, or
/// whose command never gets to its tests, says so for every mutant.
#[test]
fn a_swift_test_that_fails_now_and_then_is_asked_again() {
    if !swift_is_here() {
        return;
    }
    let manifest = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])])\n";
    let project = project(
        "swift-unsteady",
        &[
            ("Package.swift", manifest),
            (
                "Sources/Shop/Price.swift",
                "public func warm(_ n: Int) -> Bool {\n    n > 0\n}\n",
            ),
            ("Sources/checks/main.swift", ""),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import XCTest
import Shop

final class ShopTests: XCTestCase {
    func testIsWarm() throws {
        let file = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]!)
        let tries = (try? String(contentsOf: file, encoding: .utf8)) ?? ""
        try (tries + "x").write(to: file, atomically: true, encoding: .utf8)
        XCTAssertTrue(warm(5) && ![2, 7].contains(tries.count))
    }
}
"#,
            ),
        ],
    );
    let tries = Project::empty("swift-tries");
    let tries = tries.root.join("tries").display().to_string();
    let environment = [("TRIES", &*tries), ("SUPERCOV_STRONG_WORKERS", "1")];
    let command =
        "test -n \"$SUPERCOV_SWIFT_PASS$FAIL\" && test -n \"$FAIL\" && exit 3; swift test";
    let ran = project.supercov_with(&["--", "sh", "-c", command], &environment);
    ran.succeeds();
    let pass = |name: &str, value: &str| {
        let environment = [&environment[..], &[(name, value)]].concat();
        let pass = ["runs", "latest", "mutants", "test"];
        all(&project.supercov_with(&pass, &environment))
    };
    let errors = [
        "2 ConditionalBoundaryReplacement: error",
        "2 RelationalOperatorReplacement: error",
    ];
    let said = pass("FAIL", "yes");
    contains_all(&said, &["the command (exit 3) did not get to its tests: "]);
    assert_eq!(fared(&project), errors);
    let said = pass("SUPERCOV_COMMAND_TIMEOUT_MS", "soon");
    contains_all(&said, &["SUPERCOV_COMMAND_TIMEOUT_MS"]);
    // One of the pass's own ends it without a verdict.
    for (fault, judges) in [
        ("fs.canonicalize#swift-strong.root", false),
        ("store-ignore", false),
        ("fs.read_dir#swift-project.walk.read-dir", false),
        ("fs.read_dir#workspace.recover-cached-workspace", false),
        ("spawn", false),
        ("spawn#child-signal-guard.status", true),
        ("fs.read_dir#swift-evidence.read-dir", true),
        ("fs.create_dir_all#swift-run.purpose", false),
        ("fs.read#swift-strong.plan", false),
        ("fs.read#swift-build.planned", false),
        ("fs.read#swift-judge.plan", true),
        ("fs.open_with#swift-judge.results", true),
        ("fs.read#swift-judge.authored", true),
    ] {
        let said = pass("SUPERCOV_TEST_FAULT", fault);
        let place = fault.split('#').nth(1).unwrap_or(fault);
        assert!(fired_at(&said, place), "{fault}: {said}");
        let why = "[supercov] the mutants of this package are not judged: ";
        assert!(!judges || said.contains(why), "{fault}: {said}");
        let fared = fared(&project).concat();
        assert!(!fared.contains("killed"), "{fault}: {fared}");
    }

    // Supercov's part is there from the run before, unless it was cleared.
    std::fs::remove_dir_all(project.root.join(".supercov/cache/swift")).unwrap();
    let said = pass("SUPERCOV_TEST_FAULT", "fs.write#swift-tools.home");
    assert!(fired_at(&said, "swift-tools.home"), "{said}");

    // Now it runs as the command, and then for the one that lives it fails,
    // passes without the mutant, passes again, fails once more with nothing
    // beside it, passes by itself, and passes the eight times that settle it;
    // and for the other it fails, by itself again, and three times more, for
    // it has the look of what comes and goes.
    std::fs::write(&tries, "x").unwrap();
    pass("AGAIN", "yes");
    assert_eq!(
        fared(&project),
        [
            "2 ConditionalBoundaryReplacement: survived",
            "2 RelationalOperatorReplacement: killed",
        ]
    );
    assert_eq!(std::fs::read_to_string(&tries).unwrap().len(), 20);
}

/// What runs once in a process is of the test that came first, and that can be
/// another one in the pass than in the run. And a machine that is held up makes
/// no mutant late: its tests are late without it too. What a mutant breaks only
/// now and then is broken by it, where nothing fails without it.
#[test]
fn a_swift_mutant_is_not_judged_by_chance() {
    if !swift_is_here() {
        return;
    }
    let manifest = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])])\n";
    let project = project(
        "swift-by-chance",
        &[
            ("Package.swift", manifest),
            (
                "Sources/Shop/Price.swift",
                "public func first(_ n: Int) -> Bool {\n    n == 1\n}\n\npublic func five(_ n: Int) -> Bool {\n    n == 5\n}\n\npublic func warm(_ n: Int) -> Bool {\n    n > 0\n}\n\npublic func half(_ n: Int) -> Bool {\n    n == 2\n}\n\npublic func ends(_ n: Int) -> Bool {\n    n == 7\n}\n\npublic func odd(_ n: Int) -> Bool {\n    n == 9\n}\n",
            ),
            ("Sources/checks/main.swift", ""),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import XCTest
import Shop

func tried(_ name: String) throws -> Int {
    let file = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]! + name)
    let tries = (try? String(contentsOf: file, encoding: .utf8)) ?? ""
    try (tries + "x").write(to: file, atomically: true, encoding: .utf8)
    return tries.count
}

final class ShopTests: XCTestCase {
    func testA() throws {
        if try tried("first") != 1 { XCTAssertTrue(first(1)) }
    }
    func testB() throws {
        if try tried("first") != 1 { XCTAssertTrue(first(1)) }
    }
    func testHalf() throws {
        let isHalf = half(2)
        let isSteady = ProcessInfo.processInfo.environment["STEADY"] != nil
        if try tried("half") % 4 > 1 || isSteady { XCTAssertTrue(isHalf) }
    }
    func testOdd() throws {
        _ = odd(9)
        XCTAssertFalse([2, 6, 7, 8, 9].contains(try tried("odd")))
    }
    func testIsWarm() throws {
        let tries = try tried("warm")
        if (5...7).contains(tries) { sleep(60) }
        XCTAssertTrue(five(5) && warm(5))
    }
}
"#,
            ),
            (
                "Tests/ShopTests/EndsTests.swift",
                r#"import Foundation
import Shop
import Testing

@Test func thatEnds() throws {
    _ = try tried("ends")
    if !ends(7) { exit(3) }
}
@Test func thatDoesNot() {
    #expect(ends(7) || true)
}
"#,
            ),
        ],
    );
    let tries = Project::empty("swift-chances");
    let tries = tries.root.join("tries").display().to_string();
    let environment = [("TRIES", &*tries), ("SUPERCOV_STRONG_WORKERS", "1")];
    let ran = project.supercov_with(&["--", "swift", "test"], &environment);
    ran.succeeds();
    // `testA` got there in the run, and only `testB` does in the pass.
    std::fs::write(format!("{tries}first"), "x").unwrap();
    let pass = ["runs", "latest", "mutants", "test"];
    // What the run had built cannot be kept beside it: it is built again.
    let unkept = ("SUPERCOV_TEST_FAULT", "fs.rename#swift-run.kept");
    let said = all(&project.supercov_with(&pass, &[&environment[..], &[unkept]].concat()));
    let judged = [
        "2 RelationalOperatorReplacement: killed",
        "6 RelationalOperatorReplacement: killed",
        "10 ConditionalBoundaryReplacement: survived",
        "10 RelationalOperatorReplacement: killed",
        "14 RelationalOperatorReplacement: killed",
        "18 RelationalOperatorReplacement: killed",
        "22 RelationalOperatorReplacement: survived",
    ];
    assert_eq!(fared(&project), judged, "{said}");
    // After the same two: it fails, passes without its mutant, passes by
    // itself and once more, fails three times, and then without its mutant.
    let odd = format!("{tries}odd");
    assert_eq!(std::fs::read_to_string(&odd).unwrap().len(), 10);
    // After the same two: it fails, passes without its mutant, passes by
    // itself and once more, fails three of the next five, and passes the ten
    // times without its mutant.
    let half = format!("{tries}half");
    assert_eq!(std::fs::read_to_string(&half).unwrap().len(), 21);
    // After the same two: it ends its process, which names no test, and passes
    // without its mutant; and then it ends it four times more, which is enough.
    let ends = format!("{tries}ends");
    assert_eq!(std::fs::read_to_string(&ends).unwrap().len(), 8);
    // After the run and the pass's own: the first fails, passes without its
    // mutant and fails again; the second is late twice, and late without its
    // mutant; the third fails twice; and the second passes with nothing beside.
    let warm = format!("{tries}warm");
    assert_eq!(std::fs::read_to_string(&warm).unwrap().len(), 11);

    // Tests that cannot be started by themselves are by the whole command.
    std::fs::write(format!("{tries}first"), "xx").unwrap();
    let environment = [&environment[..], &[("STEADY", "yes")]].concat();
    let ran = project.supercov_with(&["--", "swift", "test"], &environment);
    ran.succeeds();
    let lost = ("SUPERCOV_TEST_FAULT", "fs.read_dir#swift-judge.bundles");
    let said = all(&project.supercov_with(&pass, &[&environment[..], &[lost]].concat()));
    assert_eq!(fared(&project), judged, "{said}");
    // The command does not say which test noticed.
    let listed = project.supercov(&["runs", "latest", "mutants", "--limit", "0", "--json"]);
    let mutants = listed.json()["data"]["mutants"].to_string();
    assert!(!mutants.contains("ShopTests/test"), "{mutants}");
}

/// The selection fails every time with the edit. The first failures are
/// intermittent, and the same test fails in the control. A second test
/// still proves the edit wrong by itself.
#[test]
fn a_swift_test_can_catch_an_edit_beside_an_unreliable_test() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-beside",
        &[
            (
                "Package.swift",
                "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])])\n",
            ),
            (
                "Sources/Shop/Price.swift",
                "public func one(_ n: Int) -> Bool {\n    n == 1\n}\n",
            ),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import XCTest
import Shop
final class ShopTests: XCTestCase {
    func testA() throws {
        _ = one(1)
        let file = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]!)
        let tries = (try? String(contentsOf: file, encoding: .utf8)) ?? ""
        try (tries + "x").write(to: file, atomically: true, encoding: .utf8)
        XCTAssertFalse([2, 5, 10].contains(tries.count))
    }
    func testB() {
        XCTAssertTrue(one(1))
    }
}
"#,
            ),
        ],
    );
    let scratch = Project::empty("swift-beside-count");
    let tries = scratch.root.join("tries");
    let env = [("TRIES", tries.to_str().unwrap())];
    project
        .supercov_with(&["--", "swift", "test"], &env)
        .succeeds();
    let pass = project.supercov_with(&["runs", "latest", "mutants", "test"], &env);
    pass.succeeds();
    assert_eq!(fared(&project), ["2 RelationalOperatorReplacement: killed"]);
    // The test fails twice in the selection and passes on both single
    // retries, then passes in three selections and fails in their control.
    assert_eq!(std::fs::read_to_string(tries).unwrap().len(), 11);
}

/// A test that needs setup from a neighbour always fails in isolation.
/// Its isolated failure cannot confirm a one-off failure in the group.
#[test]
fn a_swift_retry_needs_the_same_setup_with_and_without_the_edit() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-retry-setup",
        &[
            (
                "Package.swift",
                "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])])\n",
            ),
            (
                "Sources/Shop/Price.swift",
                "public func one(_ n: Int) -> Bool {\n    n == 1\n}\n",
            ),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import XCTest
import Shop
nonisolated(unsafe) var ready = false

final class ShopTests: XCTestCase {
    func testA() {
        _ = one(1)
        ready = true
    }
    func testB() throws {
        _ = one(1)
        let file = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]!)
        let tries = (try? String(contentsOf: file, encoding: .utf8)) ?? ""
        try (tries + (ready ? "g" : "s")).write(to: file, atomically: true, encoding: .utf8)
        XCTAssertTrue(ready)
        XCTAssertNotEqual(tries.count, 2)
    }
}
"#,
            ),
        ],
    );
    let scratch = Project::empty("swift-retry-invocations");
    let tries = scratch.root.join("tries");
    let env = [("TRIES", tries.to_str().unwrap())];
    project
        .supercov_with(&["--", "swift", "test"], &env)
        .succeeds();
    project
        .supercov_with(&["runs", "latest", "mutants", "test"], &env)
        .succeeds();
    assert_eq!(
        fared(&project),
        ["2 RelationalOperatorReplacement: survived"]
    );
    // Two baselines, the changed group and its control, then the
    // isolated test with and without the edit before trying the group again.
    let record = std::fs::read_to_string(tries).unwrap();
    assert!(record.starts_with("ggggssg"), "{record}");
}

/// Tests that are late without a mutant too, with nothing beside them, say
/// nothing of it; those that are late with it alone do.
#[test]
fn a_swift_test_that_is_late_without_its_mutant_too_proves_nothing() {
    if !swift_is_here() {
        return;
    }
    let manifest = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [\"Shop\"])])\n";
    let project = project(
        "swift-late",
        &[
            ("Package.swift", manifest),
            (
                "Sources/Shop/Price.swift",
                "public func one(_ n: Int) -> Bool {\n    n == 1\n}\n\npublic func two(_ n: Int) -> Bool {\n    n == 2\n}\n",
            ),
            ("Sources/checks/main.swift", ""),
            (
                "Tests/ShopTests/ShopTests.swift",
                r#"import XCTest
import Shop

final class ShopTests: XCTestCase {
    func testBoth() throws {
        XCTAssertTrue(one(1) || two(2))
        XCTAssertTrue(two(2) || one(1))
        guard let mutant = ProcessInfo.processInfo.environment["SUPERCOV_SWIFT_MUTANT"] else { return }
        // Without a mutant it is slow for the second time, and late for the
        // third and fifth.
        if mutant == "4294967295" {
            let file = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TRIES"]!)
            let tries = (try? String(contentsOf: file, encoding: .utf8)) ?? ""
            try (tries + "x").write(to: file, atomically: true, encoding: .utf8)
            if tries.count == 1 { sleep(8) }
            if ![2, 4].contains(tries.count) { return }
        }
        sleep(60)
    }
}
"#,
            ),
        ],
    );
    let tries = Project::empty("swift-lates");
    let tries = tries.root.join("tries").display().to_string();
    let environment = [("TRIES", &*tries), ("SUPERCOV_STRONG_WORKERS", "1")];
    let ran = project.supercov_with(&["mutants", "--", "swift", "test"], &environment);
    // The first is late alone, and not without its mutant; the second is
    // late without it once more.
    let fared = fared(&project);
    assert_eq!(
        fared,
        [
            "2 RelationalOperatorReplacement: timeout",
            "6 RelationalOperatorReplacement: survived",
        ],
        "{}",
        all(&ran)
    );
}

/// Tests that say nothing of a mutant, each in its own way: `ROLE` is what a
/// process is started for.
const UNCLEAR: &str = r#"import Dispatch
import Foundation
import Testing
import XCTest
@testable import Stock

let environment = ProcessInfo.processInfo.environment
let mutant = environment["SUPERCOV_SWIFT_MUTANT"]
let isControl = mutant == "4294967295"
let isOwn = mutant == nil && environment["PASS"] != ""

final class StockTests: XCTestCase {
    static var isWhole = false
    func testABreaks() throws {
        Self.isWhole = true
        guard isOwn else { return }
        if environment["HOW"] == "stopped" {
            let pass = URL(fileURLWithPath: environment["PASS"]!).deletingLastPathComponent()
            try "now".write(to: pass.appendingPathComponent("stopped-at"), atomically: true, encoding: .utf8)
        }
        XCTAssertNotEqual(environment["HOW"], "broken")
    }
    func testEndsEarly() {
        XCTAssertTrue(early())
        if mutant != nil && !Self.isWhole { exit(0) }
    }
    func testEndsEarlyWithout() {
        XCTAssertTrue(without())
        if isControl && !Self.isWhole { exit(0) }
    }
    func testLabels() { XCTAssertEqual(labels(["a", "b"], "b"), ["a", "b (last)"]) }
    func testBoth() { XCTAssertFalse(both(false, 3)) }
}

@Suite struct Stocked {
    @Test func lastOfTwo() { #expect(last([1, 2]) == 2) }
    @Test func lastOfOne() { #expect(last([1]) == 1) }
    @Test func inBackground() async {
        let isCounted = await withCheckedContinuation { (told: CheckedContinuation<Bool, Never>) in
            DispatchQueue.global().async { told.resume(returning: counted(3)) }
        }
        #expect(isCounted)
    }
}
"#;

/// A mutant whose tests cannot tell is judged by the whole command, and is an
/// error where that fails without it too. One that no test reaches in the
/// pass lives. A pass that is told to stop says nothing more.
#[test]
fn a_swift_mutant_whose_tests_cannot_tell_is_judged_by_the_command() {
    if !swift_is_here() {
        return;
    }
    let project = project(
        "swift-unclear",
        &[
            (
                "Package.swift",
                "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"Stock\", targets: [.target(name: \"Stock\"), .testTarget(name: \"StockTests\", dependencies: [\"Stock\"], swiftSettings: [.swiftLanguageMode(.v5)])])\n",
            ),
            ("Sources/checks/main.swift", ""),
            ("Sources/Shop/Price.swift", ""),
            (
                "Sources/Stock/Kind.swift",
                "public struct Kind {\n    public func name() -> Int { 1 }\n}\n",
            ),
            (
                "Sources/Stock/Stock.swift",
                r#"public func early() -> Bool {
    true
}
public func without() -> Bool {
    true
}
public func both(_ is: Bool, _ n: Int) -> Bool {
    `is` && n > 2
}
public func last(_ values: [Int]) -> Int {
    values[values.count - 1]
}
public func counted(_ n: Int) -> Bool {
    var at = 0
    while at != n { at = at + 1 }
    return at > 2
}
public func labels(_ names: [String], _ last: String) -> [String] {
    names.compactMap { name in
        guard !name.isEmpty else { return nil }
        var label = name
        if name == last {
            label += " (last)"
        }
        return label
    }
}
"#,
            ),
            ("Tests/StockTests/StockTests.swift", UNCLEAR),
        ],
    );
    let command = ["--", "sh", "-c", "PASS=$SUPERCOV_SWIFT_PASS swift test"];
    project.supercov(&command).succeeds();
    let pass = |how: &str| {
        let environment = [("HOW", how), ("SUPERCOV_STRONG_WORKERS", "1")];
        all(&project.supercov_with(&["runs", "latest", "mutants", "test"], &environment))
    };
    // A pass that is interrupted decides nothing.
    #[cfg(unix)]
    {
        let waits = "test -z \"$SUPERCOV_SWIFT_PASS\" || { touch \"$WAITS\"; sleep 60; }";
        let waiting = project.root.join("waits").display().to_string();
        let environment = [("WAITS", &*waiting)];
        let pass = ["runs", "latest", "mutants", "test", "--", "sh", "-c", waits];
        let mut terminal = common::OnTerminal::start_with(&project, &pass, &environment);
        let started = std::time::Instant::now();
        while !std::path::Path::new(&waiting).exists() {
            assert!(started.elapsed().as_secs() < 120, "{}", terminal.seen());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        terminal.press("\u{3}");
        let (code, seen) = terminal.finish();
        assert_eq!(code, 130, "{seen}");
        let fared = fared(&project).concat();
        assert!(!fared.contains("error"), "{fared}: {seen}");
        std::fs::remove_file(&waiting).unwrap();
    }
    // One whose code is another now is told of.
    let kind = "Sources/Stock/Stock.swift";
    project.edit(kind, "public func early", "\npublic func early");
    let said = pass("");
    assert!(fared(&project).concat().contains("error"), "{said}");
    project.edit(kind, "\npublic func early", "public func early");
    let said = pass("stopped");
    assert!(!fared(&project).concat().contains("killed"), "{said}");
    let said = pass("broken");
    let broken = fared(&project);
    assert!(
        broken.contains(&"2 SwapBooleanLiteral: error".to_owned()),
        "{broken:?}: {said}"
    );
    let said = pass("");
    assert_eq!(
        fared(&project),
        [
            "2 SwapBooleanLiteral: killed",
            "5 SwapBooleanLiteral: killed",
            "8 ChangeLogicalConnector: killed",
            "8 ConditionalBoundaryReplacement: survived",
            "8 RelationalOperatorReplacement: survived",
            "11 ArithmeticOperatorReplacement: killed",
            "15 ArithmeticOperatorReplacement: timeout",
            "15 RelationalOperatorReplacement: killed",
            "16 ConditionalBoundaryReplacement: survived",
            "16 RelationalOperatorReplacement: killed",
            "22 RelationalOperatorReplacement: error",
            "23 ArithmeticOperatorReplacement: error",
        ],
        "{said}"
    );
}

/// Supercov's own program stands in for `swift`, first on the path: a run that
/// cannot find it, or whose path nothing can go on a PATH, says so.
#[cfg(unix)]
#[test]
fn a_swift_run_that_cannot_put_its_own_program_first_says_so() {
    for (label, fault, why) in [
        (
            "swift-program",
            "current-exe",
            "could not find Supercov's own program",
        ),
        ("swift:colon", "", "separator"),
    ] {
        let project = Project::empty(label);
        project.write("Package.swift", MANIFEST);
        project.write("Sources/Shop/Price.swift", PRICE);
        let test = ["--", "swift", "test"];
        let ran = project.supercov_with(&test, &[("SUPERCOV_TEST_FAULT", fault)]);
        let said = ran.stderr();
        assert_eq!(ran.code(), 1, "{label}: {said}");
        assert!(said.contains(why), "{label}: {said}");
    }
}

/// The stand-in is Swift itself for whoever starts it outside of a run.
#[cfg(unix)]
#[test]
fn a_stand_in_without_a_run_is_swift_itself() {
    let project = Project::empty("swift-stand-in");
    let tools = Project::empty("swift-stand-in-tools");
    tools.write_script("swift", "#!/bin/sh\necho \"swift was asked: $*\"\n");
    let path = format!("{}:/usr/bin:/bin", tools.root.display());
    let ran = project.supercov_with(&["__swift", "swift", "test", "-v"], &[("PATH", &path)]);
    assert_eq!(ran.succeeds(), "swift was asked: test -v\n");
    project.supercov(&["__swift"]).exits(2);
}
