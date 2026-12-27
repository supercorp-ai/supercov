//! `supercov test`: measures the test command the project's own files name,
//! for someone who would otherwise have to say it (`supercov -- npm test`).

use std::process::ExitCode;

use supercov_engine::test_command_discovery::{Found, NotFound, discover};

use crate::{RunOptions, public_coverage_run};

pub(crate) const TEST_HELP: &str = "\
Usage: supercov test [--plan] [-- <words for the tests>]

Measures the project's test command, read from the files in this directory:

  package.json's test script   npm test, pnpm test, yarn test or bun run test,
                               as its packageManager field or lockfile says
  Cargo.toml                   cargo test (--workspace for a package that is
                               also a workspace)
  go.mod                       go test ./...
  pom.xml                      ./mvnw test, or mvn test without the wrapper
  build.gradle, settings.gradle
                               ./gradlew test, or gradle test without it
  pytest's settings or requirement
                               pytest (uv run pytest with uv.lock, poetry run
                               pytest with poetry.lock)
  test*.py without pytest      python -m unittest
  a Gemfile, gemspec or Rakefile with spec/
                               bundle exec rspec
  ... with test/               bin/rails test, or bundle exec rake test
  composer.json's test script  composer test
  artisan                      php artisan test
  bin/phpunit                  php bin/phpunit
  a runner composer.json requires
                               vendor/bin/pest, phpunit, simple-phpunit,
                               behat, codecept run, kahlan or phpspec run
  phpunit.xml without one      phpunit
  a .NET solution or project   dotnet test
  pubspec.yaml with test/      flutter test, or dart test for a package that
                               does not depend on flutter (fvm flutter test
                               with .fvmrc)
  Melos with a test script     melos run test
  CMakeLists.txt with tests    ctest --test-dir build, or the directory CMake
                               built in
  a Makefile's test or check target, beside C or C++
                               make test or make check
  Package.swift                swift test

It says which command it chose and why. Where two languages each name one,
or a language's files leave its runner open, it chooses none: measure the
one you mean with supercov -- <test command>. supercov mutants, with no run
and no command, measures what supercov test would.

  --plan    print the command it would measure, and measure nothing
  -- ...    words after -- go to the tests: supercov test -- --runInBand

Settings and --exact-attribution are those of supercov -- <test command>:
supercov --exact-attribution test.
";

/// The command line as someone would type it.
fn spoken(command: &[String]) -> String {
    command.join(" ")
}

pub(crate) fn test_command(arguments: Vec<String>, options: RunOptions) -> ExitCode {
    let mut plan = false;
    let mut rest = arguments.into_iter();
    let mut extra = Vec::new();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                print!("{TEST_HELP}");
                return ExitCode::SUCCESS;
            }
            "--plan" => plan = true,
            "--" => {
                extra.extend(rest.by_ref());
            }
            other => {
                return crate::refuse(
                    "test",
                    false,
                    format!(
                        "Unknown option: {other}. Words for the tests go after --: supercov test -- {other}"
                    ),
                    TEST_HELP,
                );
            }
        }
    }
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("[supercov] could not resolve the current directory: {error}");
            return ExitCode::from(2);
        }
    };
    let found = match discover(&root) {
        Ok(found) => found,
        Err(not_found) => {
            eprint!("{}", not_chosen(&not_found, "supercov -- <test command>"));
            return ExitCode::from(2);
        }
    };
    let command = found.with(&extra);
    if plan {
        println!("{}", spoken(&command));
        eprintln!("[supercov] from {}", found.because);
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "[supercov] measuring `{}`: {}",
        spoken(&command),
        found.because
    );
    public_coverage_run(command, options)
}

/// Why `supercov test` chose nothing, and what to do instead.
pub(crate) fn not_chosen(not_found: &NotFound, instead: &str) -> String {
    if not_found.commands.is_empty() && not_found.doubts.is_empty() {
        return format!(
            "[supercov] No test command found here: no package.json test script, Cargo.toml, go.mod, pom.xml, Gradle build, pytest settings, Python test files, Ruby spec/ or test/, PHP test script or runner, .NET solution or project, pubspec.yaml with test/, C or C++ build with tests, or Package.swift.\nGive it: {instead}\n"
        );
    }
    let commands = not_found
        .commands
        .iter()
        .map(|found| (spoken(&found.command), found.because.as_str()))
        .collect::<Vec<_>>();
    let width = commands
        .iter()
        .map(|(command, _)| command.len())
        .max()
        .unwrap_or_default();
    let mut text = String::from("[supercov] More than one test command could be this project's:\n");
    for (command, because) in &commands {
        text.push_str(&format!("  {command:width$}  from {because}\n"));
    }
    for doubt in &not_found.doubts {
        text.push_str(&format!("  {doubt}\n"));
    }
    text.push_str(&format!("Give the one you mean: {instead}\n"));
    text
}

/// The command `supercov mutants` measures first when it has neither a run
/// nor a command: the one `supercov test` would.
pub(crate) fn discovered(root: &std::path::Path) -> Result<Found, String> {
    discover(root).map_err(|not_found| not_chosen(&not_found, "supercov mutants -- <test command>"))
}
