//! Language/frontend selection for the zero-configuration public command.
//!
//! The command launch intent is authoritative; project manifests provide a
//! fallback for opaque wrappers. Multiple frontends may be selected for a
//! genuinely mixed test command. No language is guessed from source extension
//! alone.

use crate::fault_fs as fs;
use std::{collections::BTreeSet, path::Path};

use serde::{Deserialize, Serialize};

use crate::project_discovery::expanded_command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontendLanguage {
    CSharp,
    Dart,
    Cpp,
    Go,
    Jvm,
    JavaScript,
    Php,
    Python,
    Ruby,
    Rust,
    Swift,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrontendEvidence {
    pub language: FrontendLanguage,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrontendDetection {
    pub frontends: Vec<FrontendLanguage>,
    pub evidence: Vec<FrontendEvidence>,
}

fn tokens(value: &str) -> Vec<String> {
    value
        .to_ascii_lowercase()
        .split(|character: char| {
            !character.is_ascii_alphanumeric() && !matches!(character, '-' | '_' | '.')
        })
        .filter(|value| !value.is_empty())
        .map(|value| {
            Path::new(value)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(value)
                .trim_end_matches(".exe")
                .trim_end_matches(".cmd")
                .trim_end_matches(".bat")
                .to_owned()
        })
        .collect()
}

fn has_sequence(tokens: &[String], sequence: &[&str]) -> bool {
    tokens.windows(sequence.len()).any(|window| {
        window
            .iter()
            .map(String::as_str)
            .eq(sequence.iter().copied())
    })
}

#[track_caller]
fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

fn supported_by_command(
    root: &Path,
    command_tokens: &[String],
) -> Vec<(FrontendLanguage, &'static str)> {
    let mut launched = Vec::new();
    let rust_command = has_sequence(command_tokens, &["cargo", "test"])
        || has_sequence(command_tokens, &["cargo", "nextest"])
        || has_sequence(command_tokens, &["cargo-nextest", "run"])
        || has_sequence(command_tokens, &["cross", "test"])
        || has_sequence(command_tokens, &["wasm-pack", "test"]);
    if rust_command {
        launched.push((
            FrontendLanguage::Rust,
            "the expanded test command launches Cargo's test pipeline",
        ));
    }

    // `go` alone is too common a word in shell text to mean anything; the
    // launch shape is what identifies a test run.
    if has_sequence(command_tokens, &["go", "test"]) {
        launched.push((
            FrontendLanguage::Go,
            "the expanded test command launches Go's test pipeline",
        ));
    }

    let dotnet_tests = command_tokens.iter().any(|token| {
        matches!(
            token.as_str(),
            "nunit3-console" | "vstest.console" | "xunit.console"
        )
    }) || has_sequence(command_tokens, &["dotnet", "test"])
        || has_sequence(command_tokens, &["dotnet", "vstest"]);
    if dotnet_tests {
        launched.push((
            FrontendLanguage::CSharp,
            "the expanded test command launches a .NET test runner",
        ));
    }

    if crate::dart_command::runs_tests(command_tokens) {
        launched.push((
            FrontendLanguage::Dart,
            "the expanded test command launches Dart's or Flutter's tests",
        ));
    }

    #[cfg(target_os = "macos")]
    if crate::xcode_command::runs_tests(command_tokens) {
        launched.push((
            FrontendLanguage::Swift,
            "the expanded test command launches Xcode's test pipeline",
        ));
    }

    if has_sequence(command_tokens, &["swift", "test"]) {
        launched.push((
            FrontendLanguage::Swift,
            "the expanded test command launches Swift's test pipeline",
        ));
    }

    // Maven and Gradle name themselves unambiguously, so the word is enough;
    // a wrapper script is how most projects invoke Gradle. `tokens` splits on
    // `/`, so `./mvnw` arrives here as `mvnw`.
    let jvm_command = command_tokens.iter().any(|token| {
        matches!(token.as_str(), "mvn" | "mvnw" | "maven" | "gradle") || token.ends_with("gradlew")
    });
    // `ant` is also the name of other tools (Anthropic's CLI installs one), so
    // the word picks Ant only beside an Ant build file. Its launcher class is
    // unambiguous wherever it appears.
    // `tokens` splits paths on `/`, so the file's name is somewhere after the flag.
    let names_a_build_file = command_tokens
        .iter()
        .position(|token| matches!(token.as_str(), "-f" | "-file" | "-buildfile"))
        .is_some_and(|flag| {
            command_tokens[flag + 1..]
                .iter()
                .any(|token| token.ends_with(".xml"))
        });
    let ant_command = command_tokens.iter().any(|token| {
        token == "org.apache.tools.ant.launch.launcher"
            || (token == "ant" && (regular_file(&root.join("build.xml")) || names_a_build_file))
    });
    if ant_command {
        launched.push((
            FrontendLanguage::Jvm,
            "the expanded test command launches Ant",
        ));
    }
    if jvm_command {
        launched.push((
            FrontendLanguage::Jvm,
            "the expanded test command launches Maven or Gradle",
        ));
    }

    // Django's `manage.py test` runs unittest without naming it.
    let python_command = command_tokens.iter().any(|token| {
        matches!(
            token.as_str(),
            "pytest" | "py.test" | "unittest" | "tox" | "nox"
        )
    }) || has_sequence(command_tokens, &["manage.py", "test"]);
    if python_command {
        launched.push((
            FrontendLanguage::Python,
            "the expanded test command launches a Python test runner",
        ));
    }
    let ruby_command = command_tokens
        .iter()
        .any(|token| matches!(token.as_str(), "rspec" | "minitest" | "cucumber" | "m"))
        || has_sequence(command_tokens, &["rake", "spec"])
        || has_sequence(command_tokens, &["rake", "test"])
        || has_sequence(command_tokens, &["rails", "test"])
        || (command_tokens.iter().any(|token| token == "ruby")
            && command_tokens.iter().any(|token| {
                token.ends_with("_spec.rb")
                    || token.ends_with("_test.rb")
                    || token.starts_with("-itest")
                    || token.starts_with("-ispec")
            }));
    if ruby_command {
        launched.push((
            FrontendLanguage::Ruby,
            "the expanded test command launches a Ruby test runner",
        ));
    }

    if crate::php_command::runs_tests(command_tokens) {
        launched.push((
            FrontendLanguage::Php,
            "the expanded test command launches a PHP test runner",
        ));
    }

    let cpp_command = command_tokens.iter().any(|token| token == "ctest")
        || has_sequence(command_tokens, &["meson", "test"])
        || has_sequence(command_tokens, &["cmake", "--build"])
            && ["test", "check"]
                .iter()
                .any(|target| has_sequence(command_tokens, &["--target", target]));
    if cpp_command {
        launched.push((
            FrontendLanguage::Cpp,
            "the expanded test command launches the tests of a C or C++ build",
        ));
    }

    let javascript_command = command_tokens.iter().any(|token| {
        matches!(
            token.as_str(),
            "playwright" | "vitest" | "jest" | "node" | "tsx" | "ts-node"
        )
    }) || command_tokens
        .iter()
        .any(|token| token.starts_with("playwright-"));
    if javascript_command {
        launched.push((
            FrontendLanguage::JavaScript,
            "the expanded test command launches a JavaScript test/runtime process",
        ));
    }
    // `dotnet run` runs tests, a build script that does, or the server that
    // the tests of another language are for.
    if launched.is_empty() && command_tokens.iter().any(|token| token == "dotnet") {
        launched.push((
            FrontendLanguage::CSharp,
            "the expanded test command launches .NET",
        ));
    }
    launched
}

/// Whether a script of `package.json` launches a JavaScript test.
fn package_runs_tests(root: &Path) -> bool {
    let manifest = crate::php_project::json_of(&root.join("package.json"));
    let scripts = manifest["scripts"].as_object().into_iter().flatten();
    scripts
        .filter_map(|(_, script)| script.as_str())
        .any(|script| {
            supported_by_command(root, &tokens(script))
                .iter()
                .any(|(language, _)| *language == FrontendLanguage::JavaScript)
        })
}

pub fn detect_frontends(root: &Path, command: &[String]) -> FrontendDetection {
    let expanded = expanded_command(root, command);
    let command_tokens = tokens(&expanded);
    let mut selected = BTreeSet::new();
    let mut evidence = Vec::new();

    for (language, reason) in supported_by_command(root, &command_tokens) {
        selected.insert(language);
        evidence.push(FrontendEvidence {
            language,
            reason: reason.into(),
        });
    }

    // Opaque wrappers such as `make test` or `./scripts/test` do not reveal
    // their child graph before launch. Instrument every strongly evidenced
    // project frontend in that case; the eventual launch observer validates
    // which prepared frontend actually ran.
    if selected.is_empty() {
        let php = crate::php_command::has_tests(root);
        let dotnet = crate::csharp_project::is_here(root);
        let dart = crate::dart_command::is_project(root);
        let swift = crate::swift_project::is_here(root);
        let candidates = [
            (
                FrontendLanguage::CSharp,
                dotnet,
                "a .NET solution or project exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Dart,
                dart,
                "pubspec.yaml exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Go,
                regular_file(&root.join("go.mod")),
                "go.mod exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Jvm,
                ["pom.xml", "build.gradle", "build.gradle.kts", "build.xml"]
                    .iter()
                    .any(|name| regular_file(&root.join(name))),
                "a Maven, Gradle or Ant build file exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Rust,
                regular_file(&root.join("Cargo.toml")),
                "Cargo.toml exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Ruby,
                // A Flutter app has a Gemfile for what publishes it.
                !dart
                    && ["Gemfile", ".rspec", "Rakefile"]
                        .iter()
                        .any(|name| root.join(name).is_file())
                    && (root.join("spec").is_dir() || root.join("test").is_dir()),
                "Ruby project/test metadata exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Python,
                [
                    "pyproject.toml",
                    "pytest.ini",
                    "tox.ini",
                    "setup.py",
                    "setup.cfg",
                    "requirements.txt",
                    "manage.py",
                ]
                .iter()
                .any(|name| regular_file(&root.join(name))),
                "Python project/test metadata exists and the test command is opaque",
            ),
            (
                FrontendLanguage::Php,
                php,
                "a PHP test runner is configured and the test command is opaque",
            ),
            (
                FrontendLanguage::Swift,
                swift,
                "a Swift package or an Xcode project exists and the test command is opaque",
            ),
            (
                FrontendLanguage::JavaScript,
                // An application of these has one for what it builds its
                // pages with, a Dart
                // project for tools that check its commits.
                regular_file(&root.join("package.json"))
                    && (!(dotnet || php || dart || swift) || package_runs_tests(root)),
                "package.json exists and the test command is opaque",
            ),
        ];
        candidates
            .into_iter()
            .filter(|(_, present, _)| *present)
            .for_each(|(language, _, reason)| {
                selected.insert(language);
                evidence.push(FrontendEvidence {
                    language,
                    reason: reason.into(),
                });
            });
    }
    if selected.is_empty() && crate::cpp_project::has_a_build(root) {
        selected.insert(FrontendLanguage::Cpp);
        evidence.push(FrontendEvidence {
            language: FrontendLanguage::Cpp,
            reason: "a C or C++ build exists and the test command is opaque".into(),
        });
    }
    if selected.is_empty() && regular_file(&root.join("composer.json")) {
        selected.insert(FrontendLanguage::Php);
        evidence.push(FrontendEvidence {
            language: FrontendLanguage::Php,
            reason: "composer.json exists and the test command is opaque".into(),
        });
    }

    FrontendDetection {
        frontends: selected.into_iter().collect(),
        evidence,
    }
}

/// A language Supercov recognizes but cannot measure yet. Naming it turns
/// "could not determine a supported test language" into an answer the user
/// can act on: what was detected, from which signal, and where to ask for
/// (or contribute) support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedEcosystem {
    pub language: &'static str,
    pub evidence: String,
    /// True when the test command itself launches the unsupported runner.
    /// Command intent is authoritative: `supercov -- go test` deserves the
    /// Go answer even in a repository that also carries a package.json,
    /// because the manifest fallback exists only for opaque commands.
    pub from_command: bool,
}

/// Whether the expanded test command itself launches a runner Supercov
/// supports. Used to keep command-authoritative unsupported detection from
/// shadowing genuinely mixed commands like `sh -c "go test && vitest run"`.
pub fn command_launches_supported_frontend(root: &Path, command: &[String]) -> bool {
    let expanded = expanded_command(root, command);
    let command_tokens = tokens(&expanded);
    supported_by_command(root, &command_tokens)
        .into_iter()
        .next()
        .is_some()
}

/// Languages with tests that Supercov does not measure, each with the program
/// whose `test` runs them and the file its projects have.
const UNSUPPORTED: [(&str, &str, &str); 1] = [("Elixir", "mix", "mix.exs")];

pub fn detect_unsupported_ecosystem(
    root: &Path,
    command: &[String],
) -> Option<UnsupportedEcosystem> {
    let expanded = expanded_command(root, command);
    let command_tokens = tokens(&expanded);
    // `mix test`: the word alone is too common in shell text to mean anything.
    let launched = UNSUPPORTED.iter().find_map(|(language, runner, _)| {
        has_sequence(&command_tokens, &[runner, "test"]).then(|| UnsupportedEcosystem {
            language,
            evidence: format!("the test command runs `{runner}`"),
            from_command: true,
        })
    });
    launched.or_else(|| {
        UNSUPPORTED.iter().find_map(|(language, _, manifest)| {
            regular_file(&root.join(manifest)).then(|| UnsupportedEcosystem {
                language,
                evidence: format!("{manifest} is present"),
                from_command: false,
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("supercov-detection-{}-{name}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir(&root).unwrap();
        root
    }

    /// Django's runner is unittest under another name, in projects that
    /// often declare themselves only by `manage.py` and `requirements.txt`.
    #[test]
    fn a_django_project_is_python_by_its_command_or_its_files() {
        let root = fixture("django");
        fs::write(root.join("manage.py"), "import django\n").unwrap();
        fs::write(root.join("requirements.txt"), "django\n").unwrap();
        let command = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            detect_frontends(&root, &command("python manage.py test shop")).frontends,
            [FrontendLanguage::Python]
        );
        // A wrapper that names no runner still finds the project's Python.
        assert_eq!(
            detect_frontends(&root, &command("make test")).frontends,
            [FrontendLanguage::Python]
        );
        // `manage.py` running something else is not a test run.
        assert!(!command_launches_supported_frontend(
            &root,
            &command("python manage.py migrate")
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn direct_cargo_is_authoritative_even_in_a_polyglot_repository() {
        let root = fixture("cargo");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\n",
        )
        .unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test":"vitest"}}"#,
        )
        .unwrap();
        let detected = detect_frontends(&root, &["cargo".into(), "test".into()]);
        assert_eq!(detected.frontends, [FrontendLanguage::Rust]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn package_script_expansion_finds_cargo_without_hardcoding_the_repository() {
        let root = fixture("npm-cargo");
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test:rust":"cargo test --workspace"}}"#,
        )
        .unwrap();
        let detected = detect_frontends(&root, &["npm".into(), "run".into(), "test:rust".into()]);
        assert_eq!(detected.frontends, [FrontendLanguage::Rust]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mixed_shell_commands_select_both_real_frontends() {
        let root = fixture("mixed");
        let detected = detect_frontends(
            &root,
            &[
                "sh".into(),
                "-c".into(),
                "cargo test && npx vitest run".into(),
            ],
        );
        assert_eq!(
            detected.frontends,
            [FrontendLanguage::JavaScript, FrontendLanguage::Rust]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_known_unsupported_runner_is_named_from_the_command() {
        let root = fixture("elixir-command");
        let detected = detect_frontends(&root, &["mix".into(), "test".into()]);
        assert_eq!(detected.frontends, []);
        let ecosystem =
            detect_unsupported_ecosystem(&root, &["mix".into(), "test".into()]).unwrap();
        assert_eq!(ecosystem.language, "Elixir");
        assert_eq!(ecosystem.evidence, "the test command runs `mix`");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_known_unsupported_manifest_is_named_when_the_command_is_opaque() {
        let root = fixture("elixir");
        fs::write(root.join("mix.exs"), "").unwrap();
        let detected = detect_frontends(&root, &["make".into(), "test".into()]);
        assert_eq!(detected.frontends, []);
        let ecosystem =
            detect_unsupported_ecosystem(&root, &["make".into(), "test".into()]).unwrap();
        assert_eq!(ecosystem.language, "Elixir");
        assert_eq!(ecosystem.evidence, "mix.exs is present");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn maven_and_gradle_projects_select_the_jvm_frontend() {
        let root = fixture("jvm");
        fs::write(root.join("pom.xml"), "<project></project>\n").unwrap();
        for command in [
            vec!["mvn".to_string(), "test".into()],
            vec!["./mvnw".into(), "verify".into()],
            // A wrapper script is how most projects invoke Gradle.
            vec!["./gradlew".into(), "test".into()],
            vec!["gradle".into(), "check".into()],
            // An opaque wrapper reveals nothing, so the build file decides.
            vec!["make".into(), "test".into()],
        ] {
            let detected = detect_frontends(&root, &command);
            assert_eq!(detected.frontends, [FrontendLanguage::Jvm], "{command:?}");
        }
        assert!(detect_unsupported_ecosystem(&root, &["make".into(), "test".into()]).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_ant_build_selects_the_jvm_frontend() {
        let root = fixture("ant");
        fs::write(root.join("build.xml"), "<project default=\"test\"/>\n").unwrap();
        for command in [
            vec!["ant".to_string(), "test".into()],
            vec![
                "java".into(),
                "-cp".into(),
                "ant-launcher.jar".into(),
                "org.apache.tools.ant.launch.Launcher".into(),
            ],
            // A wrapper script around Ant reveals nothing; the build file decides.
            vec![
                "../../../run-single-test.sh".into(),
                ".".into(),
                "ALL".into(),
            ],
        ] {
            let detected = detect_frontends(&root, &command);
            assert_eq!(detected.frontends, [FrontendLanguage::Jvm], "{command:?}");
        }
        // A build file named on the command, with none where Supercov runs.
        let elsewhere = fixture("ant-elsewhere");
        for command in [
            vec![
                "ant".to_string(),
                "-f".into(),
                "sub/build.xml".into(),
                "test".into(),
            ],
            vec!["ant".into(), "-buildfile".into(), "module.xml".into()],
            vec![
                r"C:\tools\apache-ant\bin\ant.bat".into(),
                "-f".into(),
                "sub/build.xml".into(),
            ],
        ] {
            let detected = detect_frontends(&elsewhere, &command);
            assert_eq!(detected.frontends, [FrontendLanguage::Jvm], "{command:?}");
        }
        fs::remove_dir_all(elsewhere).unwrap();
        fs::remove_dir_all(root).unwrap();
        // Without a build file the word is another tool's, whatever it reads.
        let other = fixture("not-ant");
        for command in [
            vec!["ant".to_string(), "messages".into()],
            vec!["ant".into(), "-f".into(), "notes.txt".into()],
        ] {
            let detected = detect_frontends(&other, &command);
            assert!(
                !detected.frontends.contains(&FrontendLanguage::Jvm),
                "{command:?}: {detected:?}"
            );
        }
        fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn go_runners_and_manifests_select_the_go_frontend() {
        let root = fixture("go");
        fs::write(root.join("go.mod"), "module example.com/app\n").unwrap();
        for command in [
            vec!["go".to_string(), "test".into(), "./...".into()],
            // Opaque wrappers reveal nothing before launch, so the manifest
            // decides.
            vec!["make".into(), "test".into()],
        ] {
            let detected = detect_frontends(&root, &command);
            assert_eq!(detected.frontends, [FrontendLanguage::Go], "{command:?}");
        }
        // The word on its own is too common in shell text to mean a test run.
        assert_eq!(
            detect_frontends(&root, &["go".into(), "build".into(), "./...".into()]).frontends,
            [FrontendLanguage::Go],
            "the manifest still decides when the command says nothing"
        );
        assert!(detect_unsupported_ecosystem(&root, &["make".into(), "test".into()]).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ruby_runners_and_manifests_select_the_ruby_frontend() {
        let root = fixture("ruby");
        fs::write(root.join("Gemfile"), "source 'https://rubygems.org'\n").unwrap();
        fs::create_dir_all(root.join("spec")).unwrap();
        for command in [
            vec!["rspec".to_string()],
            vec!["bundle".into(), "exec".into(), "rspec".into()],
            vec!["ruby".into(), "-Itest".into(), "test/app_test.rb".into()],
            vec!["bin/rails".into(), "test".into()],
            vec!["make".into(), "test".into()],
        ] {
            let detected = detect_frontends(&root, &command);
            assert_eq!(detected.frontends, [FrontendLanguage::Ruby], "{command:?}");
        }
        assert!(detect_unsupported_ecosystem(&root, &["make".into(), "test".into()]).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_command_that_tests_a_build_selects_the_cpp_frontend() {
        for (command, expected) in [
            ("ctest", &[FrontendLanguage::Cpp][..]),
            ("meson test", &[FrontendLanguage::Cpp]),
            ("cmake --build b --target test", &[FrontendLanguage::Cpp]),
            ("cmake --build b --target check", &[FrontendLanguage::Cpp]),
            ("cmake --build b", &[]),
        ] {
            let root = fixture("cpp");
            let words = command.split(' ').map(str::to_owned);
            let detected = detect_frontends(&root, &words.collect::<Vec<_>>());
            assert_eq!(detected.frontends, expected, "{command}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A Dart project often has a `package.json` and a `Gemfile` too, for the
    /// tools that check its commits and publish it: an opaque command runs
    /// JavaScript tests only where a script does.
    #[test]
    fn dart_runners_and_manifests_select_the_dart_frontend() {
        use FrontendLanguage::{Dart, JavaScript};
        let opaque = ["make", "test"];
        let tests = r#"{"scripts":{"test":"vitest run"}}"#;
        let tools = r#"{"scripts":{"prepare":"husky","odd":1}}"#;
        for (files, command, expected) in [
            (vec![], vec!["flutter", "test"], vec![Dart]),
            (
                vec![("package.json", tests)],
                vec!["dart", "test"],
                vec![Dart],
            ),
            (vec![("pubspec.yaml", "")], opaque.to_vec(), vec![Dart]),
            (vec![("melos.yaml", "")], opaque.to_vec(), vec![Dart]),
            (
                vec![
                    ("pubspec.yaml", ""),
                    ("package.json", tools),
                    ("Gemfile", ""),
                    ("test/a_test.dart", ""),
                ],
                opaque.to_vec(),
                vec![Dart],
            ),
            (
                vec![("pubspec.yaml", ""), ("package.json", tests)],
                opaque.to_vec(),
                vec![Dart, JavaScript],
            ),
        ] {
            let root = fixture("dart");
            for (file, text) in &files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let command = command.iter().map(|word| (*word).to_owned());
            let detected = detect_frontends(&root, &command.collect::<Vec<_>>());
            assert_eq!(detected.frontends, expected, "{files:?}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A Swift package has a `package.json` for the tools around it, unless a
    /// script of it runs tests.
    #[test]
    fn a_swift_package_s_tools_are_no_javascript_tests() {
        use FrontendLanguage::{JavaScript, Swift};
        for (manifest, expected) in [
            (r#"{"scripts":{"lint":"prettier ."}}"#, vec![Swift]),
            (
                r#"{"scripts":{"test":"vitest run"}}"#,
                vec![Swift, JavaScript],
            ),
        ] {
            let root = fixture("swift-with-package-json");
            fs::write(root.join("Package.swift"), "").unwrap();
            fs::write(root.join("package.json"), manifest).unwrap();
            let mut found = detect_frontends(&root, &["make".into(), "test".into()]).frontends;
            found.sort();
            let mut expected = expected;
            expected.sort();
            assert_eq!(found, expected, "{manifest}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A PHP application often has a `package.json` too, for what its pages
    /// are built with: an opaque command runs JavaScript tests only where a
    /// script of it does.
    #[test]
    fn php_runners_and_manifests_select_the_php_frontend() {
        use FrontendLanguage::{JavaScript, Php};
        let opaque = ["make", "test"];
        for (files, command, expected) in [
            (vec![], vec!["vendor/bin/phpunit"], vec![Php]),
            (vec![("composer.json", "{}")], opaque.to_vec(), vec![Php]),
            (vec![("phpunit.xml", "")], opaque.to_vec(), vec![Php]),
            (
                vec![("composer.json", "{}"), ("package.json", "{}")],
                opaque.to_vec(),
                vec![JavaScript],
            ),
            (
                vec![
                    ("phpunit.xml", ""),
                    (
                        "package.json",
                        r#"{"scripts":{"build":"vite build","odd":1}}"#,
                    ),
                ],
                opaque.to_vec(),
                vec![Php],
            ),
            (
                vec![
                    ("phpunit.xml", ""),
                    ("package.json", r#"{"scripts":{"test":"vitest run"}}"#),
                ],
                opaque.to_vec(),
                vec![JavaScript, Php],
            ),
        ] {
            let root = fixture("php");
            for (file, text) in &files {
                fs::write(root.join(file), text).unwrap();
            }
            let command = command.iter().map(|word| (*word).to_owned());
            let detected = detect_frontends(&root, &command.collect::<Vec<_>>());
            let mut found = detected.frontends;
            found.sort_by_key(|language| *language == Php);
            assert_eq!(found, expected, "{files:?}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A .NET application has a `package.json` for what it builds its pages
    /// with: it is JavaScript's too where that has tests.
    #[test]
    fn a_dotnet_solution_decides_where_the_command_says_nothing() {
        let root = fixture("dotnet");
        fs::write(root.join("Shop.sln"), "").unwrap();
        let command = ["make".to_owned(), "test".to_owned()];
        for (manifest, languages) in [
            (None, vec![FrontendLanguage::CSharp]),
            (Some("no JSON"), vec![FrontendLanguage::CSharp]),
            (Some("{}"), vec![FrontendLanguage::CSharp]),
            (
                Some(r#"{"scripts": {"build": "vite build", "more": 1}}"#),
                vec![FrontendLanguage::CSharp],
            ),
            (
                Some(r#"{"scripts": {"build": "vite build", "check": "vitest run"}}"#),
                vec![FrontendLanguage::CSharp, FrontendLanguage::JavaScript],
            ),
        ] {
            if let Some(manifest) = manifest {
                fs::write(root.join("package.json"), manifest).unwrap();
            }
            let detected = detect_frontends(&root, &command);
            assert_eq!(detected.frontends, languages, "{manifest:?}");
        }
        assert!(detect_unsupported_ecosystem(&root, &command).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_explicit_unsupported_command_is_authoritative_over_manifests() {
        let root = fixture("elixir-with-package-json");
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::write(root.join("mix.exs"), "").unwrap();
        let command = vec!["mix".into(), "test".into()];
        let ecosystem = detect_unsupported_ecosystem(&root, &command).unwrap();
        assert!(ecosystem.from_command);
        assert_eq!(ecosystem.language, "Elixir");
        assert!(!command_launches_supported_frontend(&root, &command));
        // A genuinely mixed command that also launches a supported runner
        // must keep running.
        let mixed = vec![
            "sh".into(),
            "-c".into(),
            "swift test && npx vitest run".into(),
        ];
        assert!(command_launches_supported_frontend(&root, &mixed));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn supported_and_unknown_projects_stay_unnamed() {
        let root = fixture("unknown");
        assert_eq!(
            detect_unsupported_ecosystem(&root, &["cargo".into(), "test".into()]),
            None
        );
        assert_eq!(
            detect_unsupported_ecosystem(&root, &["./scripts/test".into()]),
            None
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opaque_commands_prepare_all_manifest_backed_frontends() {
        let root = fixture("opaque");
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::write(root.join("pyproject.toml"), "[project]\nname='fixture'\n").unwrap();
        let detected = detect_frontends(&root, &["make".into(), "test".into()]);
        assert_eq!(
            detected.frontends,
            [
                FrontendLanguage::JavaScript,
                FrontendLanguage::Python,
                FrontendLanguage::Rust
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Each launcher a command can name, and only a launch shape, picks its
    /// frontend; Ruby run directly picks it by its test files and flags.
    #[test]
    fn every_launcher_form_picks_its_frontend() {
        use FrontendLanguage::*;
        let picked = |command: &str| {
            supported_by_command(Path::new("/nonexistent"), &tokens(command))
                .into_iter()
                .map(|(language, _)| language)
                .collect::<Vec<_>>()
        };
        for (command, languages) in [
            ("cargo nextest run", vec![Rust]),
            ("cargo-nextest run", vec![Rust]),
            ("cross test", vec![Rust]),
            ("wasm-pack test --node", vec![Rust]),
            ("go test ./...", vec![Go]),
            ("go build", vec![]),
            ("./gradlew test", vec![Jvm]),
            ("./mvnw test", vec![Jvm]),
            ("maven test", vec![Jvm]),
            ("py.test -q", vec![Python]),
            ("nox", vec![Python]),
            ("python manage.py test", vec![Python]),
            ("m test/a_test.rb", vec![Ruby]),
            ("rake spec", vec![Ruby]),
            ("bundle exec rake test", vec![Ruby]),
            ("rails test", vec![Ruby]),
            ("ruby a_spec.rb", vec![Ruby]),
            ("ruby -Itest a.rb", vec![Ruby]),
            ("ruby -ispec a.rb", vec![Ruby]),
            ("ruby script.rb", vec![]),
            ("dotnet test Shop.sln", vec![CSharp]),
            ("dotnet vstest Shop.Tests.dll", vec![CSharp]),
            ("vstest.console.exe Shop.Tests.dll", vec![CSharp]),
            ("dotnet run --project tests/Shop.Tests", vec![CSharp]),
            // The server that another language's tests are for.
            ("dotnet run & npx playwright test", vec![JavaScript]),
            ("dotnet test && npx vitest run", vec![CSharp, JavaScript]),
            ("swift test --parallel", vec![Swift]),
            ("swift build", vec![]),
            ("playwright-ct test", vec![JavaScript]),
            ("ts-node a.ts", vec![JavaScript]),
            ("make test", vec![]),
        ] {
            assert_eq!(picked(command), languages, "{command}");
        }
        let root = std::env::temp_dir().join(format!(
            "supercov-frontends-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Rakefile"), "").unwrap();
        let opaque = ["make".to_owned(), "test".to_owned()];
        assert!(
            !detect_frontends(&root, &opaque).frontends.contains(&Ruby),
            "no test directory"
        );
        fs::create_dir(root.join("spec")).unwrap();
        assert!(detect_frontends(&root, &opaque).frontends.contains(&Ruby));
        fs::remove_dir_all(root).unwrap();
    }
}
