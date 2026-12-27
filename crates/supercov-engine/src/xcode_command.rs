//! What an `xcodebuild` command asks for, as far as the build before it goes.

use std::path::{Path, PathBuf};

use crate::fault_fs as fs;

/// Options with a value that only running tests has a use for.
const TESTS_VALUED: [&str; 21] = [
    "-collect-test-diagnostics",
    "-default-test-execution-time-allowance",
    "-maximum-concurrent-test-device-destinations",
    "-maximum-concurrent-test-simulator-destinations",
    "-maximum-parallel-testing-workers",
    "-maximum-test-execution-time-allowance",
    "-only-test-configuration",
    "-only-testing",
    "-parallel-testing-enabled",
    "-parallel-testing-worker-count",
    "-resultBundlePath",
    "-resultBundleVersion",
    "-resultStreamPath",
    "-skip-test-configuration",
    "-skip-testing",
    "-test-iterations",
    "-test-repetition-relaunch-enabled",
    "-test-timeouts-enabled",
    "-testLanguage",
    "-testRegion",
    "-xctestrun",
];

/// Those without one.
const TESTS_ONLY: [&str; 2] = ["-retry-tests-on-failure", "-run-tests-until-failure"];

/// The other options that have a value.
const VALUED: [&str; 27] = [
    "-arch",
    "-authenticationKeyID",
    "-authenticationKeyIssuerID",
    "-authenticationKeyPath",
    "-clonedSourcePackagesDirPath",
    "-configuration",
    "-defaultPackageRegistryURL",
    "-derivedDataPath",
    "-destination",
    "-destination-timeout",
    "-enableAddressSanitizer",
    "-enableCodeCoverage",
    "-enableThreadSanitizer",
    "-enableUndefinedBehaviorSanitizer",
    "-jobs",
    "-packageCachePath",
    "-packageFingerprintPolicy",
    "-packageSigningEntityPolicy",
    "-project",
    "-scheme",
    "-scmProvider",
    "-sdk",
    "-target",
    "-testPlan",
    "-toolchain",
    "-workspace",
    "-xcconfig",
];

const ACTIONS: [&str; 10] = [
    "analyze",
    "archive",
    "build",
    "build-for-testing",
    "clean",
    "docbuild",
    "install",
    "installsrc",
    "test",
    "test-without-building",
];

/// An `xcodebuild` that builds or runs tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Xcode {
    /// The project or the workspace that it names, from where it runs.
    pub(crate) file: Option<PathBuf>,
    /// What a build of the same takes: no actions, no settings, and nothing
    /// that is only for tests.
    pub(crate) options: Vec<String>,
    /// Its build settings, as `NAME=value`.
    pub(crate) settings: Vec<String>,
    /// What else it was given, for its tests.
    of_tests: Vec<String>,
    pub(crate) actions: Vec<String>,
    /// Where it has its build and its results written.
    pub(crate) derived: Option<String>,
    pub(crate) results: Option<String>,
}

impl Xcode {
    /// `None` for what builds and tests nothing, or does more than that.
    pub(crate) fn read(words: &[String]) -> Option<Self> {
        let mut read = Self::default();
        let mut rest = words.iter();
        while let Some(word) = rest.next() {
            let name = word.split(':').next().unwrap_or(word);
            if !word.starts_with('-') {
                if ACTIONS.contains(&word.as_str()) {
                    read.actions.push(word.clone());
                } else if word.contains('=') {
                    read.settings.push(word.clone());
                } else {
                    return None;
                }
                continue;
            }
            if TESTS_ONLY.contains(&word.as_str()) {
                read.of_tests.push(word.clone());
                continue;
            }
            // `-only-testing:Bundle/Class` has its value in it.
            let of_tests = TESTS_VALUED.contains(&name);
            if of_tests && name != word {
                read.of_tests.push(word.clone());
                continue;
            }
            let value = (of_tests || VALUED.contains(&name)).then(|| rest.next().cloned());
            let value = value.flatten();
            match name {
                "-derivedDataPath" => {
                    read.derived = value;
                    continue;
                }
                "-resultBundlePath" => {
                    read.results = value;
                    continue;
                }
                "-project" | "-workspace" => read.file = value.clone().map(PathBuf::from),
                // It says something, exports or creates, and builds nothing.
                name if is_question(name) => return None,
                _ => {}
            }
            let list = if of_tests {
                &mut read.of_tests
            } else {
                &mut read.options
            };
            list.push(word.clone());
            list.extend(value);
        }
        if read.actions.is_empty() {
            read.actions.push("build".into());
        }
        let known = ["build", "build-for-testing", "clean", "test", RUN];
        let is_ours = read.actions.iter().all(|it| known.contains(&it.as_str()));
        let does = read.actions.iter().any(|it| it != "clean");
        (is_ours && does).then_some(read)
    }

    /// The project that it is about, where it runs in `from`: the one it names,
    /// or the only one there.
    pub(crate) fn file_in(&self, from: &Path) -> Option<PathBuf> {
        if let Some(file) = &self.file {
            return Some(crate::swift_build::plain(&from.join(file)));
        }
        if self.of_tests.iter().any(|word| word == "-xctestrun") {
            return None;
        }
        // Where a workspace is beside a project, it has the project in it.
        let ends = [".xcworkspace", ".xcodeproj", crate::swift_project::MANIFEST];
        let mut found = names_in(from);
        found.sort();
        let found = ends
            .iter()
            .find_map(|end| found.iter().find(|name| name.ends_with(end)));
        Some(from.join(found?))
    }

    /// Whether it runs tests, or builds them for another that does.
    pub(crate) fn tests(&self) -> bool {
        self.actions.iter().any(|it| it.contains("test"))
    }

    pub(crate) fn runs_tests(&self) -> bool {
        self.actions.iter().any(|it| it == "test" || it == RUN)
    }

    /// Whether it builds, and does not only run what another built.
    pub(crate) fn builds(&self) -> bool {
        self.actions.iter().any(|it| it != RUN && it != "clean")
    }

    /// The words of a command that does `actions` of the same, with the build
    /// in `derived` and the settings that Supercov adds.
    pub(crate) fn words(&self, actions: &[&str], derived: &str, added: &[String]) -> Vec<String> {
        let mut words = self.options.clone();
        // Supercov counts, and the compiler need not do so too.
        let counts = "-enableCodeCoverage";
        if self.tests() && !words.iter().any(|word| word == counts) {
            words.extend([counts.to_owned(), "NO".into()]);
        }
        words.extend(["-derivedDataPath".into(), derived.to_owned()]);
        words.extend(actions.iter().map(|action| (*action).to_owned()));
        words.extend(joined(&self.settings, added));
        words
    }

    /// The command itself, once `is_built`: what is built is only run.
    pub(crate) fn itself(
        &self,
        is_built: bool,
        derived: &str,
        results: &str,
        added: &[String],
    ) -> Vec<String> {
        // The copy's build is Supercov's own: there is nothing to clean.
        let actions = self.actions.iter().filter(|it| *it != "clean");
        let actions = actions
            .map(|it| if it == "test" && is_built { RUN } else { it })
            .collect::<Vec<_>>();
        let mut words = self.words(&actions, derived, added);
        words.extend(self.of_tests.iter().cloned());
        if self.runs_tests() {
            words.extend(["-resultBundlePath".into(), results.to_owned()]);
        }
        words
    }
}

/// Whether a command line starts one that builds or runs tests.
pub(crate) fn runs_tests(words: &[String]) -> bool {
    let mut words = words.iter().skip_while(|word| *word != "xcodebuild");
    words.any(|word| ["build-for-testing", "test", RUN].contains(&word.as_str()))
}

/// Whether an Xcode project is in `directory`.
pub(crate) fn is_here(directory: &Path) -> bool {
    let ends = [".xcodeproj", ".xcworkspace"];
    let names = names_in(directory);
    names
        .iter()
        .any(|name| ends.iter().any(|end| name.ends_with(end)))
}

fn names_in(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    let names = entries.map(|entry| entry.file_name().into_string());
    names.filter_map(Result::ok).collect()
}

const RUN: &str = "test-without-building";

fn is_question(name: &str) -> bool {
    let begins = [
        "-check",
        "-create",
        "-download",
        "-enumerate",
        "-export",
        "-find",
        "-help",
        "-import",
        "-license",
        "-list",
        "-localiz",
        "-resolve",
        "-runFirst",
        "-show",
        "-usage",
        "-version",
    ];
    // This one only has times printed.
    name != "-showBuildTimingSummary" && begins.iter().any(|begin| name.starts_with(begin))
}

/// The settings of a command and those `added` to it: a name that both have
/// keeps what the command gave it.
fn joined(settings: &[String], added: &[String]) -> Vec<String> {
    let name = |setting: &str| setting.split('=').next().unwrap_or_default().to_owned();
    let mut joined = settings.to_vec();
    for setting in added {
        let own = joined.iter_mut().find(|own| name(own) == name(setting));
        match (own, setting.split_once("$(inherited)")) {
            (Some(own), Some((_, more))) => own.push_str(more),
            (Some(own), None) => own.clone_from(setting),
            (None, _) => joined.push(setting.clone()),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &str) -> Option<Xcode> {
        let words = words.split(' ').map(str::to_owned).collect::<Vec<_>>();
        Xcode::read(&words)
    }

    #[test]
    fn only_what_builds_or_tests_is_readied() {
        for words in [
            "-list",
            "-version",
            "-showBuildSettings -scheme App",
            "-exportArchive -archivePath a",
            "archive -scheme App",
            "clean",
            "-scheme App nonsense",
        ] {
            assert_eq!(read(words), None, "{words}");
        }
        let built = read("-scheme App -showBuildTimingSummary").unwrap();
        assert_eq!(built.actions, ["build"]);
        assert!(built.builds() && !built.tests() && !built.runs_tests());
        let run = read("test-without-building -xctestrun a.xctestrun").unwrap();
        assert!(!run.builds() && run.tests() && run.runs_tests());
        let tests = read("build-for-testing -scheme App").unwrap();
        assert!(tests.builds() && tests.tests() && !tests.runs_tests());
    }

    #[test]
    fn a_command_is_what_it_builds_and_what_it_tests() {
        let command = read("clean test -quiet -workspace a/App.xcworkspace -scheme App -destination platform=macOS -only-testing:Tests/One -only-testing Tests/Two -retry-tests-on-failure -derivedDataPath out -resultBundlePath r.xcresult OTHER_LDFLAGS=-lz A=1").unwrap();
        assert_eq!(command.file, Some("a/App.xcworkspace".into()));
        assert_eq!(command.derived.as_deref(), Some("out"));
        assert_eq!(command.results.as_deref(), Some("r.xcresult"));
        let common = "-quiet -workspace a/App.xcworkspace -scheme App -destination platform=macOS -enableCodeCoverage NO -derivedDataPath D";
        let added = [
            "OTHER_LDFLAGS=$(inherited) -lours".into(),
            "B=2".into(),
            "A=3".into(),
        ];
        assert_eq!(
            command.words(&["build-for-testing"], "D", &added).join(" "),
            format!("{common} build-for-testing OTHER_LDFLAGS=-lz -lours A=3 B=2")
        );
        let last = "-only-testing:Tests/One -only-testing Tests/Two -retry-tests-on-failure -resultBundlePath R";
        for (is_built, action) in [(true, "test-without-building"), (false, "test")] {
            assert_eq!(
                command.itself(is_built, "D", "R", &[]).join(" "),
                format!("{common} {action} OTHER_LDFLAGS=-lz A=1 {last}")
            );
        }
        let build = read("build -scheme App").unwrap();
        assert_eq!(
            build.itself(true, "D", "R", &[]).join(" "),
            "-scheme App -derivedDataPath D build"
        );
    }
}
