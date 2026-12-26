//! Whether a command runs PHP tests: by the names PHP's test runners have,
//! and through the scripts of `composer.json`.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::php_project::{CONFIGURATIONS, json_of};

/// The runners' programs, each also as the archive it may come in.
const RUNNERS: [&str; 8] = [
    "behat",
    "codecept",
    "kahlan",
    "paratest",
    "pest",
    "phpspec",
    "phpunit",
    "simple-phpunit",
];

/// The packages a project requires to have one.
const PACKAGES: [&str; 10] = [
    "behat/behat",
    "brianium/paratest",
    "codeception/codeception",
    "kahlan/kahlan",
    "nette/tester",
    "pestphp/pest",
    "phpspec/phpspec",
    "phpunit/phpunit",
    "symfony/phpunit-bridge",
    "symfony/test-pack",
];

/// Whether a command of these words, lowercase and without directories, runs
/// PHP tests.
pub(crate) fn runs_tests(words: &[String]) -> bool {
    let named = words.iter().any(|word| {
        let name = word.strip_suffix(".phar").unwrap_or(word);
        // An archive may have its version in its name.
        RUNNERS.contains(&name) || name.starts_with("phpunit-")
    });
    named
        || words.windows(2).any(|pair| {
            matches!(
                (pair[0].as_str(), pair[1].as_str()),
                ("artisan" | "sail", "test") | ("bin", "tester")
            )
        })
}

/// Whether the project at `root` has PHP tests, for a command that does not
/// say what it runs.
pub(crate) fn has_tests(root: &Path) -> bool {
    let manifest = json_of(&root.join("composer.json"));
    let requires = |section: &str| {
        PACKAGES
            .iter()
            .any(|package| manifest[section][package].is_string())
    };
    CONFIGURATIONS.iter().any(|name| root.join(name).is_file())
        || requires("require-dev")
        || requires("require")
}

/// `command` and, after it, each Composer script it runs, written out: what
/// `composer test` stands for is in `composer.json`.
pub(crate) fn with_composer_scripts(root: &Path, command: String) -> String {
    let mut written = command;
    let mut seen = BTreeSet::new();
    let mut from = 0;
    let mut directory = String::new();
    // A script may run others, which are looked for in what it added.
    while from < written.len() {
        let text = written.split_off(from);
        let mut added = String::new();
        for (elsewhere, name) in scripts_named(&text) {
            let place = elsewhere.unwrap_or(&directory).to_owned();
            if !seen.insert((place.clone(), name.to_owned())) {
                continue;
            }
            let manifest = json_of(&root.join(&place).join("composer.json"));
            for line in lines(&manifest["scripts"][name]) {
                added.push(' ');
                added.push_str(line);
            }
            directory = place;
        }
        written.push_str(&text);
        from = written.len();
        written.push_str(&added);
    }
    written
}

/// The commands of a script: one, or several.
fn lines(script: &Value) -> impl Iterator<Item = &str> {
    let several = script.as_array().into_iter().flatten();
    several.chain([script]).filter_map(Value::as_str)
}

/// Each script `text` has Composer run, with the directory it says that
/// Composer is to run in.
fn scripts_named(text: &str) -> Vec<(Option<&str>, &str)> {
    let words = text
        .split_whitespace()
        .map(|word| word.trim_matches(['"', '\'']))
        .collect::<Vec<_>>();
    let mut named = Vec::new();
    for (at, word) in words.iter().enumerate() {
        // In a script, another is `@name`.
        if let Some(name) = word.strip_prefix('@')
            && name != "composer"
        {
            named.push((None, name));
            continue;
        }
        let program = word.rsplit(['/', '\\', '@']).next();
        if !matches!(program, Some("composer" | "composer.phar" | "composer.bat")) {
            continue;
        }
        let mut directory = None;
        let mut rest = words[at + 1..].iter();
        while let Some(word) = rest.next() {
            match word.split_once('=') {
                Some(("--working-dir", place)) => directory = Some(place),
                _ if matches!(*word, "-d" | "--working-dir") => directory = rest.next().copied(),
                _ if word.starts_with('-') || matches!(*word, "run" | "run-script") => {}
                _ => {
                    named.push((directory, *word));
                    break;
                }
            }
        }
    }
    named
}
