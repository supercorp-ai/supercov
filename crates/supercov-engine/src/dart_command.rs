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

/// Only a direct invocation of package:test gives these flags their meaning
/// here. In particular, Flutter uses `-t` for a target file.
pub(crate) fn selectors(command: &[String]) -> Vec<(&'static str, &str)> {
    let [program, args @ ..] = command else {
        return vec![];
    };
    let program = program.rsplit(['/', '\\']).next().unwrap_or_default();
    if !program.eq_ignore_ascii_case("dart") && !program.eq_ignore_ascii_case("dart.exe") {
        return vec![];
    }
    let args = match args {
        [test, rest @ ..] if test == "test" => rest,
        [run, test, rest @ ..] if run == "run" && test == "test" => rest,
        _ => return vec![],
    };
    let mut args = args.iter().map(String::as_str);
    let mut selectors = Vec::new();
    let mut by_suite = false;
    let mut file_filter = false;
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "--shard-by-suite" {
            by_suite = true;
            continue;
        }
        let (option, value) = if arg.starts_with("--") {
            arg.split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)))
        } else if let Some(short) = arg.get(..2).filter(|s| s.starts_with('-')) {
            (short, (arg.len() > 2).then(|| &arg[2..]))
        } else {
            if arg.ends_with(".dart") || arg.contains(".dart?") {
                file_filter |= arg.contains(".dart?");
                selectors.push(("file", arg));
            }
            continue;
        };
        let kind = match option {
            "-n" | "--name" => "name",
            "-N" | "--plain-name" => "plain-name",
            "-t" | "--tags" | "--tag" => "tags",
            "-x" | "--exclude-tags" | "--exclude-tag" => "exclude-tags",
            "--shard-index" => "shard-index",
            "--total-shards" => "total-shards",
            _ => continue,
        };
        if let Some(value) = value.or_else(|| args.next()) {
            if matches!(kind, "tags" | "exclude-tags") {
                selectors.extend(value.split(',').map(|tag| (kind, tag)));
            } else {
                selectors.push((kind, value));
            }
        }
    }
    // A file named with and without a query takes all its tests. For
    // ordinary file lists there is no need to tell the isolate any paths.
    selectors.retain(|(kind, _)| match *kind {
        "file" => file_filter,
        "shard-index" | "total-shards" => !by_suite,
        _ => true,
    });
    selectors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shard_of_suites_leaves_each_whole() {
        let args = [
            "dart",
            "test",
            "--total-shards=2",
            "--shard-index",
            "0",
            "test/a.dart?name=x",
            "--shard-by-suite",
        ]
        .map(String::from);
        assert_eq!(selectors(&args), [("file", "test/a.dart?name=x")]);
        assert_eq!(
            selectors(&args[..6]),
            [
                ("total-shards", "2"),
                ("shard-index", "0"),
                ("file", "test/a.dart?name=x")
            ]
        );
    }

    #[test]
    fn selections_keep_name_patterns_whole_and_split_tag_lists() {
        let command = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(selectors(&[]).is_empty());
        assert!(selectors(&command("dart test")).is_empty());
        let expected = [
            ("name", "^a,b$"),
            ("plain-name", "x,y"),
            ("tags", "a"),
            ("tags", "b"),
            ("exclude-tags", "c||d"),
            ("name", "a"),
            ("exclude-tags", "e"),
            ("tags", "f"),
        ];
        for start in ["dart test", "/bin/dart run test", r"C:\sdk\dart.exe test"] {
            let args = command(&format!(
                "{start} test/a.dart --name=^a,b$ -Nx,y -t a,b --exclude-tag=c||d -na -xe --tag f -- -n ignore"
            ));
            assert_eq!(selectors(&args), expected);
        }
        for start in [
            "flutter test",
            "melos test",
            "dart run build_runner test",
            "dart analyze",
        ] {
            assert!(selectors(&command(&format!("{start} -t target"))).is_empty());
        }
        // Leave unrelated flags, directories and missing values to the
        // runner. None is a reason to drop or invent a test selector.
        let args = command("dart test --reporter expanded test -j 1 -n match --tags");
        assert_eq!(selectors(&args), [("name", "match")]);
    }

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
