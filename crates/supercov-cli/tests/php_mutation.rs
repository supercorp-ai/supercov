//! `supercov mutants` for PHP, from the command line. The tests run under a
//! test framework of a page (`SUITE`), which tells Supercov of its tests as
//! `runtime/php` has PHPUnit do; `scripts/php-coverage-integration.mjs` runs
//! the mutants of a project under PHPUnit, Pest and ParaTest.
mod common;

use std::collections::BTreeMap;

use common::{Project, contains_all};

/// The PHP to run: `SUPERCOV_PHP`, or else the PATH's. `None` where there is
/// none, unless `SUPERCOV_REQUIRE_PHP` says that there is to be one.
fn php() -> Option<String> {
    let named = std::env::var("SUPERCOV_PHP").unwrap_or_else(|_| "php".to_owned());
    let runs = std::process::Command::new(&named)
        .args(["-r", "exit(PHP_VERSION_ID >= 70400 ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        runs || std::env::var_os("SUPERCOV_REQUIRE_PHP").is_none(),
        "SUPERCOV_REQUIRE_PHP is set, but `{named}` is no PHP 7.4 or later"
    );
    runs.then_some(named)
}

/// Runs the tests of `tests/tests.php`, functions by name that return whether
/// they pass, or, while mutants are tested, those Supercov asks for.
const SUITE: &str = r#"<?php

require __DIR__ . '/../src/w.php';
$tests = require __DIR__ . '/tests.php';

function one(string $name, Closure $test): bool
{
    $told = class_exists('PHPUnit_Supercov', false);
    if ($told) PHPUnit_Supercov::begin($name, __DIR__ . '/tests.php');
    $passed = $test();
    if ($told && !$passed) PHPUnit_Supercov::ended('failed');
    if ($told) PHPUnit_Supercov::finish(0.001);
    return $passed;
}

if (interface_exists('PHPUnit_SupercovRunner', false)) {
    final class Names
    {
        public $tests = [];
        public $keys = [];
        public $numbers = [];
        private $called;

        public function __construct(array $names)
        {
            foreach ($names as $number => $name) {
                $this->tests[] = [$name, __DIR__ . '/tests.php', $number];
                $this->keys[] = $name;
                $this->numbers[$name] = $number;
            }
        }

        public function numbered(string $name, string $file): int
        {
            $number = $this->numbers[$name];
            return $this->called[$number] ?? $number;
        }

        public function calls(array $keys): void
        {
            foreach ($keys as $theirs => $key) {
                $this->called[$this->numbers[$key]] = $theirs;
            }
        }
    }

    final class Runner implements PHPUnit_SupercovRunner
    {
        public $suite;
        private $tests;
        private $failed = false;

        public function __construct(array $tests)
        {
            $this->tests = $tests;
            $this->suite = new Names(array_keys($tests));
        }

        public function run(array $selected): void
        {
            foreach ($selected as $number) {
                $name = $this->suite->keys[$number];
                $this->failed = !one($name, $this->tests[$name]) || $this->failed;
            }
        }

        public function fails(): bool
        {
            return $this->failed || (getenv('EXIT_CODE') !== false && double(1) !== 2);
        }

        public function isStrict(): bool
        {
            return false;
        }
    }

    if (getenv('NEVER_ASKS') === false) {
        PHPUnit_Supercov::takeOver(new Runner($tests));
    }
}

$passed = true;
foreach ($tests as $name => $test) {
    $passed = one($name, $test) && $passed;
}
exit($passed ? 0 : 1);
"#;

const SOURCE: &str = "<?php

function double($n)
{
    return $n * 2;
}

function triple($n)
{
    $sum = $i = 0;
    while ($i < 3) {
        $i++;
        $sum += $n;
    }
    return $sum;
}

function never()
{
    return true;
}

class Greeter
{
    public function greet()
    {
        return trim(' hi ');
    }
}
";

const TESTS: &str = "<?php

return [
    'W::doubles' => function () {
        return double(2) === 4;
    },
    'W::triples' => function () {
        return triple(2) === 6;
    },
    'W::greets' => function () {
        return (new Greeter())->greet() !== null;
    },
];
";

/// A project with that suite, committed.
fn project(label: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::empty(label);
    project.write(
        "composer.json",
        r#"{"autoload": {"files": ["src/w.php"]}, "require-dev": {"phpunit/phpunit": "*"}}"#,
    );
    project.write("src/w.php", SOURCE);
    project.write("tests/suite.php", SUITE);
    project.write("tests/tests.php", TESTS);
    for (file, text) in files {
        project.write(file, text);
    }
    project.git(&["init", "-q"]);
    project.commit("fixture");
    project
}

/// Each mutant's verdict, without its file's name.
fn verdicts(project: &Project) -> BTreeMap<String, String> {
    let mutants = project.supercov(&["runs", "latest", "mutants", "--json", "--limit", "100"]);
    let mutants = mutants.json();
    let mutants = mutants["data"]["mutants"].as_array().unwrap();
    let verdicts = mutants.iter().map(|mutant| {
        let status = mutant["strong"]["status"].as_str();
        (
            mutant["id"].as_str().unwrap().replace("src/w.php:", ""),
            status
                .or(mutant["status"].as_str())
                .unwrap_or_default()
                .to_owned(),
        )
    });
    verdicts.collect()
}

/// The ids of the mutants with that verdict.
fn those<'v>(verdicts: &'v BTreeMap<String, String>, verdict: &str) -> Vec<&'v str> {
    let those = verdicts.iter().filter(|(_, theirs)| *theirs == verdict);
    those.map(|(id, _)| id.as_str()).collect()
}

/// The verdicts of the fixture's mutants, however they are run.
fn assert_verdicts(verdicts: &BTreeMap<String, String>) {
    assert_eq!(
        those(verdicts, "no-coverage"),
        [
            "20:12-20:16:TrueValue:false",
            "20:5-20:17:ReturnRemoval:removed"
        ],
        "{verdicts:?}"
    );
    assert_eq!(
        those(verdicts, "timeout"),
        ["12:9-12:13:Increment:--"],
        "{verdicts:?}"
    );
    assert_eq!(
        those(verdicts, "survived"),
        ["27:16-27:28:UnwrapTrim:' hi '"],
        "{verdicts:?}"
    );
    assert_eq!(
        verdicts.len() - 4,
        those(verdicts, "killed").len(),
        "{verdicts:?}"
    );
}

/// Both changes run before the tests. The first test catches a missing
/// return. The second fails only once, regardless of the changed value.
#[test]
fn a_single_indirect_failure_does_not_kill_a_php_mutant() {
    let Some(php) = php() else {
        return;
    };
    let source = r#"<?php
function score($value) {
    return !$value;
}
"#;
    let tests = r#"<?php
score(false);
return [
    'Direct::test' => function () { return is_bool(score(true)); },
    'Stream::test' => function () {
        $path = getenv('ATTEMPTS');
        file_put_contents($path, "x", FILE_APPEND);
        return strlen(file_get_contents($path)) !== 3;
    },
];
"#;
    let project = project(
        "php-indirect",
        &[("src/w.php", source), ("tests/tests.php", tests)],
    );
    let command = [
        "mutants",
        "--",
        &php,
        "-d",
        "disable_functions=pcntl_fork",
        "tests/suite.php",
    ];
    // Count across the measured run, the control and both mutant attempts,
    // each in its own copy. Give PHP a regular Windows path.
    let counter = Project::empty("php-attempts");
    let path = counter.root.join("attempts");
    let name = path.to_str().unwrap();
    let attempts = name.strip_prefix(r"\\?\").unwrap_or(name);
    project.supercov_with(
        &command,
        &[("SUPERCOV_STRONG_JOBS", "1"), ("ATTEMPTS", attempts)],
    );
    let results = verdicts(&project);
    assert_eq!(std::fs::read(&path).unwrap(), b"xxxx", "{results:?}");
    assert_eq!(
        those(&results, "error"),
        ["3:12-3:19:LogicalNot:$value"],
        "{results:?}"
    );
    assert_eq!(
        those(&results, "killed"),
        ["3:5-3:20:ReturnRemoval:removed"],
        "{results:?}"
    );
}

/// A change to subtraction makes amount(2) zero, so the second test
/// passes even without setup. With the original code it needs setup.
/// Neither change to the integer should be killed by that missing step.
#[test]
fn a_php_mutant_that_masks_missing_setup_is_not_a_control() {
    let Some(php) = php() else {
        return;
    };
    let source = r#"<?php
function setupValue()
{
    return true;
}
function amount($n)
{
    return $n + 2;
}
"#;
    let tests = r#"<?php
$ready = false;
return [
    'W::setup' => function () use (&$ready) {
        $ready = setupValue();
        return $ready === true;
    },
    'W::amount' => function () use (&$ready) {
        $value = amount(2);
        return is_int($value) && ($ready || $value === 0);
    },
];
"#;
    // The two tests belong to one class.
    let suite = SUITE.replace("'/tests.php', $number]", "'/tests.php', 0]");
    let project = project(
        "php-order",
        &[
            ("src/w.php", source),
            ("tests/tests.php", tests),
            ("tests/suite.php", &suite),
        ],
    );
    let command = ["mutants", "--", &php, "tests/suite.php"];
    project
        .supercov_with(&command, &[("SUPERCOV_STRONG_JOBS", "1")])
        .succeeds();
    let results = verdicts(&project);
    assert_eq!(
        those(&results, "survived"),
        [
            "8:12-8:18:Plus:-",
            "8:17-8:18:DecrementInteger:1",
            "8:17-8:18:IncrementInteger:3",
        ],
        "{results:?}"
    );
    assert_eq!(those(&results, "killed").len(), 3, "{results:?}");

    // Even on the same files, earlier runs could have credited a kill
    // to the test that ran without its setup. Check again just once.
    let first = project.latest();
    let file = format!(".supercov/runs/{first}/run.json");
    let mut run: serde_json::Value = serde_json::from_str(&project.read(&file)).unwrap();
    let old = "supercov-php-php-owned-v1";
    assert_ne!(run["integrity"]["instrumenterVersion"], old);
    run["integrity"]["instrumenterVersion"] = old.into();
    project.write(&file, &run.to_string());
    let fresh = project.supercov_with(&command, &[("SUPERCOV_STRONG_JOBS", "1")]);
    contains_all(&fresh.stderr(), &["PHP mutant(s) in 1 file(s)"]);
    assert!(!fresh.succeeds().contains("kept from"));
    let second = project.latest();
    assert_ne!(first, second);
    assert_eq!(verdicts(&project), results);
    let again = project.supercov(&command).succeeds();
    assert!(again.contains("ran 0 mutant(s)"), "{again}");
    assert_eq!(project.latest(), second);
}

/// Every mutant has the verdict its tests give it, whether PHP forks for each
/// or starts the command again, in one process or several. Verdicts that
/// nothing changed are not reached again.
#[test]
fn php_mutants_run_against_the_tests_that_reach_them() {
    let Some(php) = php() else {
        return;
    };
    let project = project("php-mutants-run", &[]);
    let command = ["mutants", "--", &php, "tests/suite.php"];
    let two = [("SUPERCOV_STRONG_JOBS", "2")];
    let ran = project.supercov_with(&command, &two);
    contains_all(
        &ran.stderr(),
        &["PHP mutant(s) in 1 file(s)", "in 2 process(es)"],
    );
    ran.succeeds();
    let forked = verdicts(&project);
    assert_verdicts(&forked);
    assert!(forked.contains_key("25:5-25:26:PublicVisibility:protected"));
    let again = project.supercov(&command);
    assert!(
        !again.stderr().contains("PHP mutant(s) in"),
        "{}",
        again.stderr()
    );

    // A source changed since: its mutants are new, and one process runs them.
    project.edit("src/w.php", "function never", "// Never.\nfunction never");
    let without = "disable_functions=pcntl_fork";
    let command = ["mutants", "--", &php, "-d", without, "tests/suite.php"];
    let one = [("SUPERCOV_STRONG_JOBS", "1")];
    let ran = project.supercov_with(&command, &one);
    contains_all(&ran.stderr(), &["in 1 process(es)"]);
    ran.succeeds();
    assert_eq!(verdicts(&project).len(), forked.len());
}

/// A command whose exit code is not its tests' alone says so of a mutant too.
/// One that never says which tests it has judges none.
#[test]
fn a_php_command_s_exit_code_and_silence() {
    let Some(php) = php() else {
        return;
    };
    let mut tests = TESTS.replace("double(2) === 4", "double(2) > 0");
    tests = tests.replace("triple(2) === 6", "triple(2) > 0");
    let project = project("php-mutants-exit", &[("tests/tests.php", &tests)]);
    let command = ["mutants", "--", &php, "tests/suite.php"];
    project.supercov(&command).succeeds();
    let lenient = verdicts(&project);
    let division = "5:12-5:18:Multiplication:/";
    assert_eq!(lenient[division], "survived", "{lenient:?}");

    let silent = self::project("php-mutants-silent", &[]);
    let command = ["mutants", "--", &php, "tests/suite.php"];
    let ran = silent.supercov_with(&command, &[("NEVER_ASKS", "1")]);
    contains_all(&ran.stderr(), &["some of its tests did not run"]);
    ran.exits(2);
}

/// Each step of a pass failing alone ends it saying so, or costs it a
/// verdict and never gives a wrong one. The next pass is as if nothing was.
#[test]
fn a_php_pass_whose_own_step_fails_says_so() {
    let Some(php) = php() else {
        return;
    };
    let measured = project("php-mutants-steps", &[]);
    let command = ["--", php.as_str(), "tests/suite.php"];
    measured
        .supercov_with(&command, &[("SUPERCOV_MUTANTS", "1")])
        .succeeds();
    let one = ("SUPERCOV_STRONG_JOBS", "1");
    let pass = ["runs", "latest", "mutants", "test"];
    for (fault, said) in [
        ("fs.read#php-strong.plan", "plan.json"),
        ("fs.open_with#php-strong.results", "results"),
        ("fs.canonicalize#php-strong.root", "test fault"),
        ("fs.read_dir#php-project.walk.read-dir", "test fault"),
        (
            "fs.create_dir_all#workspace.copy-into.create-dir-all",
            "test fault",
        ),
        ("fs.write#php-workspace.furnish.write", "supercov_"),
        ("php-strong-listen", "could not run the tests"),
        ("spawn#php-strong.start", "could not run the tests"),
    ] {
        let ran = measured.supercov_with(&pass, &[("SUPERCOV_TEST_FAULT", fault), one]);
        let stderr = ran.stderr();
        assert_ne!(ran.code(), 0, "{fault}: {stderr}");
        assert!(stderr.contains("test fault"), "{fault}: {stderr}");
        assert!(stderr.contains(said), "{fault}: {stderr}");
        assert!(!stderr.contains("panicked at"), "{fault}: {stderr}");
    }
    // A connection that breaks as it is taken up is a process that is gone.
    let broken = ("SUPERCOV_TEST_FAULT", "php-strong-line");
    let ran = measured.supercov_with(&pass, &[broken, one]);
    assert!(!ran.stderr().contains("panicked at"), "{}", ran.stderr());
    // The file a mutant has of its own, put in its place and taken away.
    for fault in ["own-file.write", "own-file.restore"] {
        let fault = format!("fs.write#php-strong.{fault}");
        let ran = measured.supercov_with(&pass, &[("SUPERCOV_TEST_FAULT", &fault), one]);
        assert!(!ran.stderr().contains("panicked at"), "{}", ran.stderr());
        let verdicts = verdicts(&measured);
        assert_ne!(
            verdicts["25:5-25:26:PublicVisibility:protected"], "survived",
            "{fault}"
        );
    }
    measured.supercov_with(&pass, &[one]).succeeds();
    assert_verdicts(&verdicts(&measured));
}

/// A test that ends the process its suite is in costs the pass that process:
/// the mutant it was for is tried once more, and then has no verdict.
#[cfg(unix)]
#[test]
fn a_php_test_that_ends_the_suite_s_own_process() {
    let Some(php) = php() else {
        return;
    };
    let tests = TESTS.replace(
        "return double(2) === 4;",
        "if (double(2) === 1) posix_kill(posix_getppid(), SIGKILL);
        return double(2) === 4;",
    );
    let has = "exit(function_exists('posix_kill') && function_exists('pcntl_fork') ? 0 : 1);";
    let has = std::process::Command::new(&php).args(["-r", has]).status();
    if !has.is_ok_and(|status| status.success()) {
        return;
    }
    let project = project("php-mutants-ends", &[("tests/tests.php", &tests)]);
    let command = ["mutants", "--", &php, "tests/suite.php"];
    project.supercov_with(&command, &[("SUPERCOV_STRONG_JOBS", "3")]);
    let verdicts = verdicts(&project);
    assert_eq!(verdicts["5:12-5:18:Multiplication:/"], "error");
    assert_eq!(verdicts["12:9-12:13:Increment:--"], "timeout");
}
