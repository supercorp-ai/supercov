//! An `xcodebuild` command's run, from the command line. The project is an app
//! kept in the Mac's sandbox, with tests of both libraries that run in it.
#![cfg(target_os = "macos")]
mod common;

use common::{Project, contains_all};

/// Whether Xcode is here, and not only the command line tools: as for Swift
/// itself, `SUPERCOV_REQUIRE_SWIFT` says that it is to be.
fn xcode_is_here() -> bool {
    let asked = std::process::Command::new("xcodebuild")
        .arg("-version")
        .output();
    let is_here = asked.is_ok_and(|asked| asked.status.success());
    assert!(
        is_here || std::env::var_os("SUPERCOV_REQUIRE_SWIFT").is_none(),
        "SUPERCOV_REQUIRE_SWIFT is set, but `xcodebuild -version` does not work here"
    );
    is_here
}

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/xcode-app"
);

/// The app, committed.
fn app(label: &str) -> Project {
    let project = Project::empty(label);
    let copied = std::process::Command::new("cp")
        .args(["-R", &format!("{FIXTURE}/."), "."])
        .current_dir(&project.root)
        .status();
    assert!(copied.unwrap().success());
    project.write(".gitignore", ".supercov/\nout/\n");
    project.git(&["init", "-q"]);
    project.commit("app");
    project
}

const MAC: &str = "platform=macOS";

fn tested<'a>(destination: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    let command = [
        "--",
        "xcodebuild",
        "test",
        "-scheme",
        "Shop",
        "-destination",
    ];
    [&command[..], &[destination], more].concat()
}

fn summary(project: &Project) -> String {
    project.supercov(&["runs", "latest"]).succeeds()
}

fn all(ran: &common::Ran) -> String {
    format!("{}{}", ran.stdout(), ran.stderr())
}

/// Each mutant of the app by the tests in it: the one of what the app shows is
/// in code that no test runs, and the app runs as it starts.
fn mutants_fare(project: &Project, destination: &str) {
    let words = [&["mutants"], &tested(destination, &[])[..]].concat();
    let said = project.supercov(&words);
    said.succeeds();
    contains_all(
        &said.stdout(),
        &[
            "killed        2",
            "survived      2",
            "error         0",
            "Shop/Price.swift:10  ConditionalBoundaryReplacement  > → >=",
            "Shop/ShopApp.swift:7  SwapBooleanLiteral  false → true",
        ],
    );
    // The app is started for many of them, and not Xcode for each.
    let told = all(&said);
    assert!(!told.contains("could be run"), "{told}");
    let killed = ["runs", "latest", "mutants", "--status", "killed", "--json"];
    contains_all(&project.supercov(&killed).succeeds(), &["Labels/few()"]);
}

/// Both test libraries, each test with its own coverage; what the second run
/// builds; and that a change of anything is built.
#[test]
fn an_xcode_app_is_measured_by_its_own_command() {
    if !xcode_is_here() {
        return;
    }
    let project = app("xcode-app");
    let ran = project.supercov(&tested(MAC, &[]));
    ran.succeeds();
    contains_all(
        &all(&ran),
        &[
            "building the copy with probes",
            "5 test(s) across 2 source file(s)",
        ],
    );
    contains_all(&summary(&project), &["Passed      4", "Skipped     1"]);
    let gaps = project
        .supercov(&["runs", "latest", "file", "Shop/Price.swift"])
        .succeeds();
    contains_all(&gaps, &["neverCalled"]);
    let of = |line: &str| {
        let place = format!("Shop/Price.swift:{line}");
        project
            .supercov(&["runs", "latest", "line", &place])
            .succeeds()
    };
    // The one that is true of both conditions, and the ones that are not.
    let member = of("11");
    assert!(member.contains("LabelTests/testMembersPayLess"), "{member}");
    assert!(!member.contains("Labels/"), "{member}");
    contains_all(&of("13"), &["Labels/few()", "Labels/guests(_:)"]);
    // The compiler left the other platform's out.
    assert!(!of("6").contains("Labels/few()"));
    let slow = project
        .supercov(&["runs", "latest", "--tag", "slow"])
        .succeeds();
    contains_all(&slow, &["1"]);

    mutants_fare(&project, MAC);

    let again = project.supercov(&tested(MAC, &[]));
    again.succeeds();
    assert!(
        !all(&again).contains("building the copy"),
        "{}",
        all(&again)
    );
    contains_all(&summary(&project), &["Passed      4", "Skipped     1"]);

    // No source of Swift's, and the app is another all the same.
    project.write("Shop/motto.txt", "Buy three\n");
    let failed = project.supercov(&tested(MAC, &[]));
    failed.exits(65);
    contains_all(
        &all(&failed),
        &["building the copy", "** TEST EXECUTE FAILED **"],
    );
    contains_all(&summary(&project), &["Passed      3", "Failed      1"]);
}

/// Both switches run as the app starts. A hosted bundle fails on one
/// switch every time. On the other it fails just once and then times out.
/// Running the original command resolves the second case.
#[test]
fn an_xcode_bundle_must_repeat_an_app_startup_failure() {
    if !xcode_is_here() {
        return;
    }
    let project = app("xcode-startup");
    project.write(
        "Shop/ShopApp.swift",
        r#"import SwiftUI

@main
struct ShopApp: App {
    init() {
        Price.ready = true
        Price.inStock = true
    }
    var body: some Scene {
        WindowGroup { Text("Shop") }
    }
}
"#,
    );
    project.write(
        "Shop/Price.swift",
        r#"enum Price {
    nonisolated(unsafe) static var ready: Bool?
    nonisolated(unsafe) static var inStock: Bool?
}
"#,
    );
    project.write(
        "ShopTests/ShopTests.swift",
        r#"import XCTest
@testable import Shop

final class StockTests: XCTestCase {
    func testReady() {
        XCTAssertEqual(Price.ready, true)
    }
    func testStock() throws {
        if Price.inStock == false, let plan = ProcessInfo.processInfo.environment["SUPERCOV_SWIFT_PLAN"] {
            let folder = URL(fileURLWithPath: plan).deletingLastPathComponent()
            let mark = folder.appendingPathComponent("first-stock-attempt")
            if FileManager.default.fileExists(atPath: mark.path) {
                Thread.sleep(forTimeInterval: 60)
            }
            try Data().write(to: mark)
            XCTFail("unavailable")
        }
    }
}
"#,
    );
    let words = [&["mutants"], &tested(MAC, &[])[..]].concat();
    project.supercov(&words).succeeds();
    let result = project
        .supercov(&["runs", "latest", "mutants", "--json"])
        .json();
    let edits = result["data"]["mutants"].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0]["strong"]["status"], "killed");
    assert_eq!(
        edits[0]["strong"]["killedBy"],
        "ShopTests::ShopTests.StockTests/testReady"
    );
    assert_eq!(edits[1]["strong"]["status"], "survived");
}

/// Built by one command and tested by another, in places of the user's own.
#[test]
fn an_xcode_build_and_its_tests_may_be_two_commands() {
    if !xcode_is_here() {
        return;
    }
    let project = app("xcode-two");
    let script = "set -e
        xcrun xcodebuild clean build-for-testing -quiet -project Shop.xcodeproj -scheme Shop -destination platform=macOS -derivedDataPath out/derived SWIFT_ACTIVE_COMPILATION_CONDITIONS='DEBUG EXTRA'
        xcodebuild test-without-building -project Shop.xcodeproj -scheme Shop -destination platform=macOS -derivedDataPath out/derived -resultBundlePath out/tests.xcresult -only-testing:ShopTests/Labels
        xcodebuild test-without-building -xctestrun out/derived/Build/Products/*.xctestrun -destination platform=macOS -only-testing:ShopTests/LabelTests/testMotto
        xcodebuild -version";
    let ran = project.supercov(&["--", "sh", "-c", script]);
    ran.succeeds();
    contains_all(&summary(&project), &["Total       3", "Passed      3"]);
    // Asked for by the command, and so the project's.
    assert!(project.root.join("out/tests.xcresult").is_dir());
    assert!(!project.root.join("out/derived").exists());
}

/// A package that both `swift test` and Xcode test is rewritten by each from
/// what the project has, and not from what the other made of it.
#[test]
fn a_package_is_measured_the_same_by_swift_and_by_xcode() {
    if !xcode_is_here() {
        return;
    }
    let project = Project::empty("xcode-package");
    project.write(".gitignore", ".supercov/\n.build/\n");
    project.write(
        "Package.swift",
        "// swift-tools-version:6.0
import PackageDescription
let package = Package(
  name: \"Toll\", platforms: [.macOS(.v14)], products: [.library(name: \"Toll\", targets: [\"Toll\"])],
  targets: [.target(name: \"Toll\"), .testTarget(name: \"TollTests\", dependencies: [\"Toll\"])])
",
    );
    project.write(
        "Sources/Toll/Toll.swift",
        "public func toll(_ axles: Int) -> Int {
  if axles > 2 {
    return 9
  }
  return 4
}
",
    );
    project.write(
        "Tests/TollTests/TollTests.swift",
        "import Testing
import Toll
@Test func car() { #expect(toll(2) == 4) }
",
    );
    project.git(&["init", "-q"]);
    project.commit("package");
    let swift = ["--", "swift", "test"];
    let xcode = "-- xcodebuild test -scheme Toll -destination platform=macOS";
    let xcode = xcode.split(' ').collect::<Vec<_>>();
    let measured = |command: &[&str]| {
        project.supercov(command).succeeds();
        let file = ["runs", "latest", "file", "Sources/Toll/Toll.swift"];
        let said = project.supercov(&file).succeeds();
        // All but the name of the run.
        let lines = said.lines().filter(|line| !line.contains("run_"));
        lines.collect::<Vec<_>>().join("\n")
    };
    let first = measured(&swift);
    assert!(first.contains('3'), "{first}");
    for command in [&xcode[..], &swift, &xcode] {
        assert_eq!(measured(command), first, "{command:?}");
    }
}

/// What cannot be measured is built and tested as it is, and what does not
/// compile fails as it does.
#[test]
fn an_xcode_command_that_cannot_be_measured_ends_as_it_does() {
    if !xcode_is_here() {
        return;
    }
    let project = app("xcode-refused");
    let unknown = project.supercov(&["--", "xcodebuild", "test", "-scheme", "Other"]);
    unknown.exits(65);
    contains_all(
        &all(&unknown),
        &[
            "is built as it is, and not measured",
            "no run was published",
        ],
    );
    let device = "generic/platform=iOS";
    let script = format!(
        "xcodebuild build-for-testing -quiet -scheme Shop -destination '{device}' CODE_SIGNING_ALLOWED=NO"
    );
    let ran = project.supercov(&["--", "sh", "-c", &script]);
    contains_all(
        &all(&ran),
        &["it is built for a device (arm64-apple-ios17.0)"],
    );

    project.edit("Shop/Price.swift", "        1\n", "        \"1\"\n");
    let broken = project.supercov(&tested(MAC, &[]));
    broken.exits(65);
    assert!(
        !all(&broken).contains("back to the project"),
        "{}",
        all(&broken)
    );
    contains_all(
        &all(&broken),
        &[
            "cannot convert return expression",
            "** TEST BUILD FAILED **",
        ],
    );
}

/// A simulator that this Mac has, on for as long as this is held. Xcode turns
/// one that it finds off on and off again each time, which takes a slow Mac
/// eight minutes of its three processors.
struct Phone {
    number: String,
    was_on: bool,
}

fn simctl(words: &[&str]) -> Option<Vec<u8>> {
    let mut simctl = std::process::Command::new("xcrun");
    let asked = simctl.arg("simctl").args(words).output().ok()?;
    asked.status.success().then_some(asked.stdout)
}

fn simulator() -> Option<Phone> {
    let told = simctl(&["list", "devices", "available", "-j"])?;
    let told = serde_json::from_slice::<serde_json::Value>(&told).ok()?;
    let systems = told["devices"].as_object()?.iter();
    let systems = systems.filter(|(system, _)| system.contains("iOS"));
    let devices = systems.filter_map(|(_, devices)| devices.as_array());
    let phones = devices.flatten().filter_map(|device| {
        let name = device["name"].as_str()?;
        let number = device["udid"]
            .as_str()
            .filter(|_| name.contains("iPhone"))?;
        Some((device["state"] == "Booted", number.to_owned()))
    });
    let (was_on, number) = phones.max_by_key(|(was_on, _)| *was_on)?;
    simctl(&["bootstatus", &number, "-b"]).expect("the simulator starts");
    Some(Phone { number, was_on })
}

impl Drop for Phone {
    fn drop(&mut self) {
        if !self.was_on {
            simctl(&["shutdown", &self.number]);
        }
    }
}

/// For an iPhone what `#if` leaves in is other code. The project says of
/// itself what it is, where the command does not say.
#[test]
fn an_xcode_app_is_measured_in_a_simulator() {
    if !xcode_is_here() {
        return;
    }
    let Some(phone) = simulator() else {
        eprintln!("no iPhone simulator is here");
        return;
    };
    let number = &phone.number;
    let project = app("xcode-phone");
    project.write(
        "check.sh",
        &format!(
            "xcodebuild test -scheme Shop -destination 'platform=iOS Simulator,id={number}'\n"
        ),
    );
    project.supercov(&["--", "sh", "check.sh"]).succeeds();
    contains_all(&summary(&project), &["Passed      4", "Skipped     1"]);
    let mark = project
        .supercov(&["runs", "latest", "line", "Shop/Price.swift:6"])
        .succeeds();
    contains_all(&mark, &["Labels/few()"]);
    mutants_fare(&project, &format!("platform=iOS Simulator,id={number}"));
}
