//! How the tests of an `xcodebuild` ended, from the result bundle it writes.
//!
//! XCTest tells an observer in the tests' own process. Swift Testing tells
//! only who started it, which is Xcode, and what Xcode was told is in there.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fault_fs as fs;
use crate::swift_build::{Package, Target};
use crate::swift_evidence::{Recorded, SWIFT_TESTING};

/// A test of Swift Testing, as Xcode has it.
#[derive(Debug, PartialEq)]
struct Ended {
    /// `Module.Suite/test()`.
    name: String,
    status: &'static str,
    milliseconds: u64,
    tags: Vec<String>,
}

/// Notes how the tests of `package` ended, by the files in `told`, each with the
/// path of a result bundle in it.
pub(crate) fn add(
    recorded: &mut Recorded,
    package: &Package,
    told: &[PathBuf],
) -> Result<(), String> {
    for path in told {
        // Where Xcode wrote none, no test ended.
        let bundle = fs::read(path).unwrap_or_default();
        let bundle = PathBuf::from(&*String::from_utf8_lossy(&bundle));
        if !bundle.exists() {
            continue;
        }
        let environment = crate::swift_tools::environment_of(std::env::vars_os());
        for ended in read(&environment, &bundle, &package.targets)? {
            let test = recorded.test(&ended.name, SWIFT_TESTING);
            test.status = ended.status;
            test.tags = ended.tags;
            *test.milliseconds.get_or_insert_default() += ended.milliseconds;
        }
    }
    if !package.is_project {
        return Ok(());
    }
    for test in recorded.tests.values_mut() {
        // No two files of a module have the same name.
        let of = package.targets.iter();
        let of = of.filter(|target| target.module == test.package);
        let mut files = of.flat_map(|target| &target.sources);
        if let (None, Some((name, _))) = (&test.file, &test.place) {
            let is_it = |file: &&String| file.rsplit('/').next() == Some(name);
            test.file = files.find(is_it).cloned();
        }
    }
    Ok(())
}

/// Reads the result bundle at `path`, of tests that `targets` have.
fn read(
    environment: &[(OsString, OsString)],
    path: &Path,
    targets: &[Target],
) -> Result<Vec<Ended>, String> {
    let path = path.display().to_string();
    let words = [
        "xcresulttool",
        "get",
        "test-results",
        "tests",
        "--path",
        &path,
    ];
    let output = crate::swift_tools::run(environment, "xcrun", &words, None)?;
    let told = serde_json::from_slice::<Value>(&output.stdout)
        .map_err(|error| format!("xcresulttool: {error}"))?;
    let mut found = Vec::new();
    take(&told["testNodes"], targets, &mut found);
    Ok(found)
}

fn take(nodes: &Value, targets: &[Target], found: &mut Vec<Ended>) {
    for node in nodes.as_array().into_iter().flatten() {
        if node["nodeType"] != "Test Case" {
            take(&node["children"], targets, found);
            continue;
        }
        let at = node["nodeIdentifierURL"].as_str().unwrap_or_default();
        let Some(name) = name_of(at, targets) else {
            continue;
        };
        let seconds = node["durationInSeconds"].as_f64().unwrap_or_default();
        found.push(Ended {
            name,
            status: match node["result"].as_str() {
                Some("Passed" | "Expected Failure") => "passed",
                Some("Skipped") => "skipped",
                _ => "failed",
            },
            milliseconds: (seconds * 1000.0).ceil() as u64,
            tags: crate::swift_build::strings(&node["tags"]),
        });
    }
}

/// `Module.Suite/test()` of `test://com.apple.xcode/App/Bundle/Suite/test()`:
/// `None` for a test of XCTest, whose name has no parentheses there.
fn name_of(at: &str, targets: &[Target]) -> Option<String> {
    let rest = at.strip_prefix("test://")?;
    let mut parts = rest.splitn(4, '/').skip(2);
    let (bundle, test) = (parts.next()?, parts.next()?);
    if !test.ends_with(')') {
        return None;
    }
    let bundle = decoded(bundle);
    let target = targets.iter().find(|target| target.name == bundle);
    let module = target.map_or(&bundle, |target| &target.module);
    Some(format!("{module}.{}", decoded(test)))
}

/// Text of an address, where `%20` is a space.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((byte, after)) = rest.split_first() {
        let written = (*byte == b'%').then(|| after.get(..2)).flatten();
        let written = written.and_then(|digits| std::str::from_utf8(digits).ok());
        let written = written.and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(written.unwrap_or(*byte));
        rest = &after[if written.is_some() { 2 } else { 0 }..];
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_is_named_as_swift_testing_names_it() {
        let targets = [Target {
            name: "Shop Tests".into(),
            module: "Shop_Tests".into(),
            ..Target::default()
        }];
        for (at, name) in [
            (
                "App/Shop%20Tests/Suite/one()",
                Some("Shop_Tests.Suite/one()"),
            ),
            ("App/Other/one(_:)", Some("Other.one(_:)")),
            ("App/Other/%60a%20/%zz%60()", Some("Other.`a /%zz`()")),
            ("App/Other/Class/testOne", None),
            ("App/Other", None),
        ] {
            let read = name_of(&format!("test://com.apple.xcode/{at}"), &targets);
            assert_eq!(read.as_deref(), name, "{at}");
        }
        assert_eq!(name_of("elsewhere", &targets), None);
    }

    #[test]
    fn how_a_test_ended_is_what_xcode_says() {
        let case = |name: &str, result: &str| {
            serde_json::json!({
                "nodeType": "Test Case",
                "nodeIdentifierURL": format!("test://com.apple.xcode/App/T/{name}"),
                "result": result,
                "durationInSeconds": 0.0011,
                "tags": ["slow"],
            })
        };
        let nodes = serde_json::json!([{"nodeType": "Test Plan", "children": [
            case("a()", "Passed"),
            case("b()", "Failed"),
            case("c()", "Skipped"),
            case("d()", "Expected Failure"),
            case("K/testE", "Passed"),
        ]}]);
        let mut found = Vec::new();
        take(&nodes, &[], &mut found);
        let ended = found.iter().map(|it| (it.name.as_str(), it.status));
        assert_eq!(
            ended.collect::<Vec<_>>(),
            [
                ("T.a()", "passed"),
                ("T.b()", "failed"),
                ("T.c()", "skipped"),
                ("T.d()", "passed")
            ]
        );
        assert_eq!(
            (found[0].milliseconds, &*found[0].tags),
            (2, &["slow".to_owned()][..])
        );
    }
}
