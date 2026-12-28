//! The test command a project runs, read from the files in its directory, for
//! `supercov test`: the command someone would type there to run every test.
//!
//! Each language has one way to say it, checked in this directory alone (a
//! parent's or child's files belong to another project). Where two languages
//! each have one, which is this project's suite is not something the files
//! say, so none is chosen and both are named.

use std::fs;
use std::path::Path;

/// A command found, and what in the directory says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub command: Vec<String>,
    /// The files that decided it, for the line that says what was chosen.
    pub because: String,
    /// npm and Composer pass options after `npm test` to themselves unless a
    /// `--` comes first.
    separate_extra: bool,
}

impl Found {
    /// The command with words to pass on to the tests.
    pub fn with(&self, extra: &[String]) -> Vec<String> {
        let mut command = self.command.clone();
        if self.separate_extra && !extra.is_empty() {
            command.push("--".into());
        }
        command.extend(extra.iter().cloned());
        command
    }
}

/// Why no command was chosen: nothing here says how the tests run when
/// both are empty, otherwise every command and doubt found, none of which
/// can be the answer alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFound {
    pub commands: Vec<Found>,
    /// A language whose files are here without saying which runner it uses.
    pub doubts: Vec<String>,
}

/// What `npm init` writes as the test script: a placeholder, not a suite.
const NPM_PLACEHOLDER: &str = "no test specified";

/// The wrapper's file this system can start: on Windows the batch file, as a
/// shell script beside it cannot run there.
#[cfg(windows)]
const MAVEN_WRAPPER: &str = "mvnw.cmd";
#[cfg(not(windows))]
const MAVEN_WRAPPER: &str = "mvnw";
#[cfg(windows)]
const GRADLE_WRAPPER: &str = "gradlew.bat";
#[cfg(not(windows))]
const GRADLE_WRAPPER: &str = "gradlew";

pub fn discover(root: &Path) -> Result<Found, NotFound> {
    let mut commands = Vec::new();
    let mut doubts = Vec::new();
    for answer in [
        javascript, rust, go, java, python, ruby, php, dotnet, dart, swift,
    ]
    .into_iter()
    .filter_map(|language| language(root))
    {
        match answer {
            Ok(command) => commands.push(command),
            Err(doubt) => doubts.push(doubt),
        }
    }
    // C and C++ are beside other languages too often to be a second answer.
    if commands.is_empty() && doubts.is_empty() {
        match cpp(root) {
            Some(Ok(command)) => commands.push(command),
            Some(Err(doubt)) => doubts.push(doubt),
            None => {}
        }
    }
    if commands.len() == 1 && doubts.is_empty() {
        return Ok(commands.remove(0));
    }
    Err(NotFound { commands, doubts })
}

/// `ctest` where CMake is told of tests, or the target a makefile has for
/// them.
fn cpp(root: &Path) -> Option<Result<Found, String>> {
    if !crate::cpp_project::has_a_build(root) {
        return None;
    }
    if let Some(script) = read(root, "CMakeLists.txt") {
        let script = script.to_ascii_lowercase();
        if script.contains("enable_testing") || script.contains("include(ctest)") {
            let builds = crate::cpp_build::configured_in(root);
            let build = match builds.as_slice() {
                [] => "build",
                [only] => only,
                several if several.iter().any(|build| build == "build") => "build",
                several => {
                    return Some(Err(format!(
                        "CMake built it in several directories ({}): name one, as in ctest --test-dir {}",
                        several.join(", "),
                        several[0]
                    )));
                }
            };
            let build = if build.is_empty() { "." } else { build };
            let mut command = vec!["ctest", "--test-dir", build];
            let cache = read(&root.join(build), "CMakeCache.txt");
            let configuration = match &cache {
                Some(cache) => crate::cpp_build::one_of_several(cache),
                // Visual Studio's are what CMake writes there unasked.
                None => cfg!(windows).then_some("Debug"),
            };
            if let Some(configuration) = configuration {
                command.extend(["-C", configuration]);
            }
            return found(&command, "CMakeLists.txt".into());
        }
    }
    crate::cpp_build::MAKEFILES.into_iter().find_map(|file| {
        let text = read(root, file)?;
        let target = ["test", "check"].into_iter().find(|target| {
            text.lines().any(|line| {
                line.strip_prefix(target)
                    .is_some_and(|rest| rest.trim_start().starts_with(':'))
            })
        })?;
        found(&["make", target], file.into())
    })
}

fn read(root: &Path, file: &str) -> Option<String> {
    fs::read_to_string(root.join(file)).ok()
}

fn exists(root: &Path, file: &str) -> bool {
    root.join(file).exists()
}

fn words(command: &[&str]) -> Vec<String> {
    command.iter().map(|word| (*word).to_owned()).collect()
}

fn found(command: &[&str], because: String) -> Option<Result<Found, String>> {
    Some(Ok(Found {
        command: words(command),
        because,
        separate_extra: false,
    }))
}

fn javascript(root: &Path) -> Option<Result<Found, String>> {
    let manifest: serde_json::Value = serde_json::from_str(&read(root, "package.json")?).ok()?;
    let script = manifest.pointer("/scripts/test")?.as_str()?;
    if script.contains(NPM_PLACEHOLDER) {
        return None;
    }
    // The package manager the project says it uses, or the one whose lockfile
    // it keeps; npm where neither says.
    let declared = manifest
        .get("packageManager")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.split('@').next())
        .filter(|name| matches!(*name, "npm" | "pnpm" | "yarn" | "bun"))
        .map(|name| (name, "the packageManager field".to_owned()));
    let locked = || {
        [
            ("bun", "bun.lock"),
            ("bun", "bun.lockb"),
            ("pnpm", "pnpm-lock.yaml"),
            ("yarn", "yarn.lock"),
            ("npm", "package-lock.json"),
        ]
        .into_iter()
        .find(|(_, lockfile)| exists(root, lockfile))
        .map(|(name, lockfile)| (name, lockfile.to_owned()))
    };
    let (manager, how) = declared
        .or_else(locked)
        .unwrap_or(("npm", "no lockfile".to_owned()));
    // `bun test` is Bun's own runner, not the package's script.
    let command = match manager {
        "bun" => words(&["bun", "run", "test"]),
        other => words(&[other, "test"]),
    };
    Some(Ok(Found {
        command,
        because: format!("the test script in package.json, run with {manager} ({how})"),
        separate_extra: manager == "npm",
    }))
}

fn rust(root: &Path) -> Option<Result<Found, String>> {
    let manifest: toml::Table = read(root, "Cargo.toml")?.parse().ok()?;
    // A package that is also a workspace tests itself alone unless asked for
    // its members too; `default-members` says the workspace chose for itself.
    let workspace = manifest.get("workspace").and_then(toml::Value::as_table);
    let every_member = manifest.contains_key("package")
        && workspace.is_some_and(|workspace| !workspace.contains_key("default-members"));
    if every_member {
        return found(
            &["cargo", "test", "--workspace"],
            "Cargo.toml, a package that is also a workspace".into(),
        );
    }
    found(&["cargo", "test"], "Cargo.toml".into())
}

fn go(root: &Path) -> Option<Result<Found, String>> {
    exists(root, "go.mod").then_some(())?;
    found(&["go", "test", "./..."], "go.mod".into())
}

// A wrapper is named by its path on every system: a bare name is looked for on
// PATH alone, and the extension is found from PATHEXT.
fn java(root: &Path) -> Option<Result<Found, String>> {
    let maven = exists(root, "pom.xml");
    let gradle = [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ]
    .into_iter()
    .find(|file| exists(root, file));
    match (maven, gradle) {
        (true, Some(file)) => Some(Err(format!(
            "pom.xml and {file} are both here, so Maven and Gradle could each be the build"
        ))),
        (true, None) if exists(root, MAVEN_WRAPPER) => {
            found(&["./mvnw", "test"], "pom.xml and the Maven wrapper".into())
        }
        (true, None) => found(&["mvn", "test"], "pom.xml".into()),
        (false, Some(file)) if exists(root, GRADLE_WRAPPER) => found(
            &["./gradlew", "test"],
            format!("{file} and the Gradle wrapper"),
        ),
        (false, Some(file)) => found(&["gradle", "test"], file.into()),
        (false, None) => None,
    }
}

/// A requirement naming pytest itself: `pytest`, `pytest>=8`, `pytest[psutil]`,
/// not `pytest-cov`.
fn names_pytest(requirement: &str) -> bool {
    let name = requirement
        .trim_start()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .next()
        .unwrap_or_default();
    name.eq_ignore_ascii_case("pytest")
}

/// Whether a parsed pyproject.toml mentions pytest anywhere: its settings,
/// or a dependency in any of the places the build tools keep them.
fn toml_mentions_pytest(value: &toml::Value) -> bool {
    match value {
        toml::Value::String(text) => names_pytest(text),
        toml::Value::Array(items) => items.iter().any(toml_mentions_pytest),
        toml::Value::Table(table) => table
            .iter()
            .any(|(key, value)| names_pytest(key) || toml_mentions_pytest(value)),
        _ => false,
    }
}

fn python(root: &Path) -> Option<Result<Found, String>> {
    let pyproject = read(root, "pyproject.toml")
        .and_then(|text| text.parse::<toml::Table>().ok())
        .map(toml::Value::Table);
    let in_settings = |file: &str, section: &str| {
        read(root, file).is_some_and(|text| text.lines().any(|line| line.trim() == section))
    };
    let requirement_files = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.starts_with("requirements") && name.ends_with(".txt")) || name == "Pipfile"
        })
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect::<Vec<_>>();
    let pytest = exists(root, "pytest.ini")
        || exists(root, "conftest.py")
        || in_settings("setup.cfg", "[tool:pytest]")
        || in_settings("tox.ini", "[pytest]")
        || pyproject.as_ref().is_some_and(toml_mentions_pytest)
        || requirement_files
            .iter()
            .any(|text| text.lines().any(names_pytest));
    if pytest {
        // A project uv or Poetry manages runs its tools in the environment
        // they keep.
        let (prefix, how): (&[&str], &str) = if exists(root, "uv.lock") {
            (&["uv", "run"], ", run with uv (uv.lock)")
        } else if exists(root, "poetry.lock") {
            (&["poetry", "run"], ", run with Poetry (poetry.lock)")
        } else {
            (&[], "")
        };
        let command = [prefix, &["pytest"]].concat();
        return found(&command, format!("pytest's settings or requirement{how}"));
    }
    if exists(root, "manage.py") {
        return Some(Err(
            "manage.py is here: a Django project, whose tests need its settings".into(),
        ));
    }
    // unittest finds test*.py here, and in the test packages below.
    let unittest = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("test")
                && (name.ends_with(".py") || entry.path().join("__init__.py").exists())
        });
    if unittest {
        return found(
            &["python", "-m", "unittest"],
            "test files and no pytest".into(),
        );
    }
    None
}

fn ruby(root: &Path) -> Option<Result<Found, String>> {
    // `spec/` and `test/` are common in other languages' projects too.
    let gemspec = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".gemspec"));
    (exists(root, "Gemfile") || gemspec || exists(root, "Rakefile")).then_some(())?;
    let bundled = exists(root, "Gemfile");
    let rspec = exists(root, ".rspec") || exists(root, "spec");
    let minitest = exists(root, "test");
    let run = |command: &[&'static str]| -> Vec<&'static str> {
        if bundled {
            [&["bundle", "exec"], command].concat()
        } else {
            command.to_vec()
        }
    };
    match (rspec, minitest) {
        (true, true) => Some(Err(
            "spec/ and test/ are both here, so RSpec and Minitest could each be the suite".into(),
        )),
        (true, false) => found(&run(&["rspec"]), "spec/ or .rspec".into()),
        (false, true) if exists(root, "bin/rails") => {
            found(&["bin/rails", "test"], "test/ and bin/rails".into())
        }
        (false, true) if exists(root, "Rakefile") => {
            found(&run(&["rake", "test"]), "test/ and a Rakefile".into())
        }
        _ => None,
    }
}

/// The files that say which Flutter a project is to be run with, by FVM.
const FVM: [&str; 2] = [".fvm/fvm_config.json", ".fvmrc"];

fn dart(root: &Path) -> Option<Result<Found, String>> {
    let manifest = read(root, "pubspec.yaml").unwrap_or_default();
    // A repository of many packages has scripts that run through them all.
    for (file, text, path) in [
        (
            "melos.yaml",
            read(root, "melos.yaml"),
            &["scripts", "test"][..],
        ),
        (
            "pubspec.yaml",
            Some(manifest.clone()),
            &["melos", "scripts", "test"],
        ),
    ] {
        if crate::dart_project::value_at(&text.unwrap_or_default(), path).is_some() {
            return found(
                &["melos", "run", "test"],
                format!("the test script in {file}"),
            );
        }
    }
    if manifest.is_empty() || !root.join("test").is_dir() {
        return None;
    }
    let flutter = crate::dart_project::Pubspec::read(&manifest).flutter;
    let program = if flutter { "flutter" } else { "dart" };
    let because = if flutter {
        "pubspec.yaml, which depends on flutter"
    } else {
        "pubspec.yaml and test/"
    };
    match FVM.into_iter().find(|file| exists(root, file)) {
        Some(file) => found(&["fvm", program, "test"], format!("{because}, and {file}")),
        None => found(&[program, "test"], because.into()),
    }
}

/// The packages that run PHP tests, and the program each brings with the words
/// that make it run them all.
type PhpRunner = (&'static str, &'static [&'static str]);

/// Those that run PHPUnit's tests. Pest runs them beside its own.
const PHPUNIT_RUNNERS: [PhpRunner; 3] = [
    ("pestphp/pest", &["pest"]),
    ("phpunit/phpunit", &["phpunit"]),
    ("symfony/phpunit-bridge", &["simple-phpunit"]),
];

const OTHER_PHP_RUNNERS: [PhpRunner; 4] = [
    ("behat/behat", &["behat"]),
    ("codeception/codeception", &["codecept", "run"]),
    ("kahlan/kahlan", &["kahlan"]),
    ("phpspec/phpspec", &["phpspec", "run"]),
];

fn php(root: &Path) -> Option<Result<Found, String>> {
    let manifest = crate::php_project::json_of(&root.join("composer.json"));
    if !manifest["scripts"]["test"].is_null() {
        return Some(Ok(Found {
            command: words(&["composer", "test"]),
            because: "the test script in composer.json".into(),
            separate_extra: true,
        }));
    }
    // Laravel's and Symfony's applications each bring a program for it.
    if exists(root, "artisan") {
        return found(&["php", "artisan", "test"], "artisan".into());
    }
    if root.join("bin/phpunit").is_file() {
        return found(&["php", "bin/phpunit"], "bin/phpunit".into());
    }
    let required = |runners: &[PhpRunner]| {
        let required = |(package, _): &&PhpRunner| {
            ["require-dev", "require"]
                .iter()
                .any(|section| !manifest[section][*package].is_null())
        };
        runners.iter().find(required).copied()
    };
    let (package, program) = match (required(&PHPUNIT_RUNNERS), required(&OTHER_PHP_RUNNERS)) {
        (Some((one, _)), Some((other, _))) => {
            return Some(Err(format!(
                "composer.json requires {one} and {other}, so either could run the suite"
            )));
        }
        (one, other) => match one.or(other) {
            Some(runner) => runner,
            None => {
                let configuration = crate::php_project::CONFIGURATIONS
                    .into_iter()
                    .find(|file| exists(root, file))?;
                return found(&["phpunit"], configuration.into());
            }
        },
    };
    let set = |name: &str| manifest["config"][name].as_str();
    let programs = set("bin-dir").map_or_else(
        || format!("{}/bin", set("vendor-dir").unwrap_or("vendor")),
        str::to_owned,
    );
    let installed = format!("{programs}/{}", program[0]);
    let command = [&[installed.as_str()], &program[1..]].concat();
    found(&command, format!("composer.json, which requires {package}"))
}

fn swift(root: &Path) -> Option<Result<Found, String>> {
    let manifest = crate::swift_project::MANIFEST;
    exists(root, manifest).then(|| found(&["swift", "test"], manifest.into()))?
}

/// `dotnet test` takes the solution or the project in the directory, where
/// there is one: a solution and a project of the same name are one too.
fn dotnet(root: &Path) -> Option<Result<Found, String>> {
    let (solutions, projects) = crate::csharp_project::solutions_and_projects(root);
    let stem = |name: &String| Path::new(name).with_extension("");
    match (solutions.as_slice(), projects.as_slice()) {
        ([], []) => None,
        ([one], []) | ([], [one]) => found(&["dotnet", "test"], one.clone()),
        ([solution], [project]) if stem(solution) == stem(project) => {
            found(&["dotnet", "test"], solution.clone())
        }
        ([solution], _) => found(&["dotnet", "test", solution], solution.clone()),
        _ => Some(Err(format!(
            "dotnet test takes one solution or project, and there are several here: {}",
            [solutions, projects].concat().join(", ")
        ))),
    }
}
