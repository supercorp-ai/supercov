//! What a `swift` command asks for, as far as the build before it goes.

use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use crate::xcode_command::Xcode;

/// Options of `swift test` that `swift build` does not have, each with a
/// value.
const TESTS_VALUED: [&str; 15] = [
    "--attachments-path",
    "--event-stream-output-path",
    "--event-stream-version",
    "--experimental-attachments-path",
    "--experimental-event-stream-output",
    "--experimental-event-stream-version",
    "--experimental-maximum-parallelization-width",
    "--filter",
    "--num-workers",
    "--repeat-until",
    "--repetitions",
    "--skip",
    "--specifier",
    "--test-product",
    "--xunit-output",
];

/// Those without one, and those of `swift run`.
const TESTS_ONLY: [&str; 18] = [
    "--debugger",
    "--disable-swift-testing",
    "--disable-testable-imports",
    "--disable-xctest",
    "--enable-experimental-swift-testing",
    "--enable-swift-testing",
    "--enable-testable-imports",
    "--enable-xctest",
    "--list-tests",
    "--no-parallel",
    "--parallel",
    "--repl",
    "--run",
    "--show-code-coverage-path",
    "--show-codecov-path",
    "--show-coverage-path",
    "--skip-build",
    "-l",
];

/// Options with a value that they all have.
const VALUED: [&str; 31] = [
    "--arch",
    "--build-path",
    "--build-system",
    "--cache-path",
    "--config-path",
    "--configuration",
    "--default-registry-url",
    "--experimental-codesize-profile-output-dir",
    "--explicit-target-dependency-import-check",
    "--jobs",
    "--manifest-cache",
    "--netrc-file",
    "--package-path",
    "--pkg-config-path",
    "--resolver-fingerprint-checking",
    "--resolver-signing-entity-checking",
    "--sanitize",
    "--scratch-path",
    "--sdk",
    "--security-path",
    "--swift-sdk",
    "--swift-sdks-path",
    "--toolset",
    "--traits",
    "--triple",
    "-Xcc",
    "-Xcxx",
    "-Xlinker",
    "-Xswiftc",
    "-c",
    "-j",
];

/// A `swift build`, `swift run` or `swift test`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Launch {
    pub(crate) tests: bool,
    /// The package's directory, from where the command runs.
    pub(crate) package: PathBuf,
    /// What `swift build` takes to build the same.
    pub(crate) options: Vec<String>,
    /// What `swift package` takes to find the same package.
    pub(crate) place: Vec<String>,
    pub(crate) scratch: Option<PathBuf>,
    pub(crate) release: bool,
    pub(crate) native: bool,
    pub(crate) traits: Traits,
    /// The words that the compiler gets.
    pub(crate) compiler: Vec<String>,
    /// Where the command itself has its tests' events written.
    pub(crate) events: Option<PathBuf>,
    /// Set for an `xcodebuild`, which has none of the rest but `tests`.
    #[cfg(target_os = "macos")]
    pub(crate) project: Option<Xcode>,
}

/// Which of a package's traits are on.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum Traits {
    #[default]
    Default,
    All,
    Only(Vec<String>),
}

impl Launch {
    /// `None` for what builds nothing.
    pub(crate) fn read(words: &[String]) -> Option<Self> {
        let (verb, words) = words.split_first()?;
        if !matches!(verb.as_str(), "build" | "run" | "test") {
            return None;
        }
        let mut launch = Self {
            tests: verb == "test",
            package: ".".into(),
            ..Self::default()
        };
        let mut rest = words.iter();
        while let Some(word) = rest.next() {
            // The program to run: what comes after it is its own.
            if verb == "run" && !word.starts_with('-') {
                break;
            }
            let (name, written) = match word.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
                _ => (word.as_str(), None),
            };
            if TESTS_ONLY.contains(&name) {
                continue;
            }
            let of_tests = TESTS_VALUED.contains(&name) || launch.tests && name == "-s";
            let mut value = written.clone();
            if value.is_none() && (of_tests || VALUED.contains(&name)) {
                value = rest.next().cloned();
            }
            if of_tests {
                if name.ends_with("event-stream-output-path") || name.ends_with("stream-output") {
                    launch.events = value.map(PathBuf::from);
                }
                continue;
            }
            launch.options.push(word.clone());
            if written.is_none() {
                launch.options.extend(value.clone());
            }
            let value = value.unwrap_or_default();
            match name {
                "--package-path" => launch.package = value.into(),
                "--scratch-path" | "--build-path" => launch.scratch = Some(value.into()),
                "--configuration" | "-c" => launch.release = value == "release",
                "--build-system" => launch.native = value == "native",
                "--traits" => {
                    let names = value.split(',').map(str::trim).map(str::to_owned);
                    launch.traits = Traits::Only(names.collect());
                }
                "--enable-all-traits" => launch.traits = Traits::All,
                "--disable-default-traits" => launch.traits = Traits::Only(Vec::new()),
                "-Xswiftc" => launch.compiler.push(value),
                _ => {}
            }
        }
        for name in ["--package-path", "--scratch-path", "--build-path"] {
            let at = launch.options.iter().position(|word| {
                word == name
                    || word
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with('='))
            });
            if let Some(at) = at {
                let words = if launch.options[at] == name { 2 } else { 1 };
                let words = launch.options.iter().skip(at).take(words);
                launch.place.extend(words.cloned());
            }
        }
        Some(launch)
    }

    /// Where it builds, for a package in `directory`.
    pub(crate) fn scratch_in(&self, directory: &Path, from: &Path) -> PathBuf {
        match &self.scratch {
            Some(scratch) => from.join(scratch),
            None => directory.join(".build"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(command: &str) -> Option<Launch> {
        let words = command.split_whitespace().map(str::to_owned);
        Launch::read(&words.collect::<Vec<_>>())
    }

    #[test]
    fn what_builds_nothing_is_left_to_swift() {
        for command in ["", "--version", "package describe", "main.swift"] {
            assert_eq!(read(command), None, "{command}");
        }
    }

    /// The build before a command gets what decides how it builds, and none of
    /// what is about running the tests or the program.
    #[test]
    fn a_build_is_asked_for_what_the_command_builds() {
        for (command, options) in [
            ("test", ""),
            (
                "test --filter A -s B --parallel --num-workers=3 -c release",
                "-c release",
            ),
            (
                "test --xunit-output out.xml -Xswiftc -DA --jobs=2",
                "-Xswiftc -DA --jobs=2",
            ),
            ("build --product tool -v", "--product tool -v"),
            ("build -DA=1", "-DA=1"),
            (
                "run -c release tool -c debug --package-path x",
                "-c release",
            ),
            ("run --skip-build --package-path=a tool", "--package-path=a"),
            ("test -c", "-c"),
        ] {
            let launch = read(command).unwrap();
            assert_eq!(launch.options.join(" "), options, "{command}");
            assert_eq!(launch.tests, command.starts_with("test"), "{command}");
        }
    }

    #[test]
    fn a_command_says_which_package_and_where_it_is_built() {
        let launch =
            read("test --scratch-path=out -c release --package-path tools --build-system native")
                .unwrap();
        assert_eq!(launch.package, Path::new("tools"));
        assert_eq!(
            launch.place,
            ["--package-path", "tools", "--scratch-path=out"]
        );
        assert!(launch.release && launch.native);
        let from = Path::new("/copy");
        assert_eq!(
            launch.scratch_in(&from.join("tools"), from),
            Path::new("/copy/out")
        );
        let launch = read("build --build-path here -c debug --build-system swiftbuild").unwrap();
        assert_eq!(launch.place, ["--build-path", "here"]);
        assert!(!launch.release && !launch.native);
        let launch = read("test").unwrap();
        assert_eq!(launch.package, Path::new("."));
        assert_eq!(
            launch.scratch_in(&from.join("tools"), from),
            Path::new("/copy/tools/.build")
        );
    }

    #[test]
    fn traits_flags_and_events_are_read() {
        let only =
            |names: &[&str]| Traits::Only(names.iter().map(|name| (*name).to_owned()).collect());
        for (command, traits) in [
            ("test", Traits::Default),
            ("test --enable-all-traits", Traits::All),
            ("test --disable-default-traits", only(&[])),
            ("test --traits=A,B", only(&["A", "B"])),
        ] {
            assert_eq!(read(command).unwrap().traits, traits, "{command}");
        }
        assert_eq!(
            read("test -Xswiftc -D -Xswiftc A").unwrap().compiler,
            ["-D", "A"]
        );
        for (command, events) in [
            (
                "test --event-stream-output-path a.json --event-stream-version 0",
                Some("a.json"),
            ),
            (
                "test --experimental-event-stream-output=b.json",
                Some("b.json"),
            ),
            ("test --filter a", None),
        ] {
            assert_eq!(
                read(command).unwrap().events,
                events.map(PathBuf::from),
                "{command}"
            );
        }
    }
}
