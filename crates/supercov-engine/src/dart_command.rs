//! Whether a command runs Dart tests: by the words that `dart`, `flutter` and
//! what starts them are given.

use std::path::Path;

/// The files at a project's root that say it is Dart's.
const MANIFESTS: [&str; 2] = ["melos.yaml", "pubspec.yaml"];

/// Whether a command of these words, lowercase and without directories, runs
/// Dart tests.
pub(crate) fn runs_tests(words: &[String]) -> bool {
    let words = words
        .iter()
        .map(String::as_str)
        .filter(|word| !word.starts_with('-'))
        .collect::<Vec<_>>();
    (0..words.len()).any(|at| {
        matches!(
            words[at..],
            // What a Dart repository of many packages runs everything by.
            ["melos", ..]
                | ["dart" | "flutter" | "patrol" | "very_good", "test", ..]
                | ["flutter", "drive", ..]
                | ["dart" | "pub", "run", "test", ..]
                | ["build_runner", "test", ..]
        )
    })
}

/// Whether the project at `root` is Dart's, for a command that does not say
/// what it runs.
pub(crate) fn is_project(root: &Path) -> bool {
    MANIFESTS.iter().any(|name| root.join(name).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_runs_dart_tests_is_told_by_its_words() {
        let runs = |command: &str| {
            let words = command.split(' ').map(str::to_owned);
            runs_tests(&words.collect::<Vec<_>>())
        };
        for command in [
            "dart test",
            "dart test --coverage=coverage test a_test.dart",
            "dart run test",
            "dart run --enable-asserts test test",
            "dart run build_runner test -- -p vm",
            "flutter test",
            "flutter --no-version-check test --coverage",
            "flutter drive --target=integration_test app_test.dart",
            "flutter pub run test",
            "fvm flutter test",
            "puro dart test",
            "very_good test --coverage",
            "patrol test",
            "melos run unit",
            "dart run melos exec -- flutter analyze",
        ] {
            assert!(runs(command), "{command}");
        }
        for command in [
            "dart run bin main.dart",
            "dart analyze",
            "flutter build apk",
            "npm run test",
            "test",
            "dart",
            "",
        ] {
            assert!(!runs(command), "{command}");
        }
    }

    #[test]
    fn a_project_of_dart_s_is_told_by_its_manifest() {
        let root = tempfile::tempdir().unwrap().keep();
        let root = crate::test_directory::TestDirectory::adopt(root);
        assert!(!is_project(&root));
        std::fs::write(root.join("pubspec.yaml"), "name: a\n").unwrap();
        assert!(is_project(&root));
    }
}
