//! What the compiler answers to `#if`, for a compiler that does not list it.
//!
//! Swift 6.3 prints all it knows with `-print-static-build-config`. An older
//! one is asked: a source with a condition for each thing worth knowing, and
//! in each a warning, which the compiler prints where the condition holds.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use crate::csharp_tools::failed;
use crate::fault_fs as fs;
use crate::swift_tools::Toolchain;

/// What each kind of fact is called, how `#if` asks for it, and what there is
/// to ask for.
const KINDS: [(&str, &str, &[&str]); 7] = [
    (
        "targetOSs",
        "os",
        &[
            "Android", "Cygwin", "FreeBSD", "Haiku", "Linux", "OSX", "OpenBSD", "PS4", "WASI",
            "Windows", "iOS", "macOS", "none", "tvOS", "visionOS", "watchOS", "xrOS",
        ],
    ),
    (
        "targetArchitectures",
        "arch",
        &[
            "arm",
            "arm64",
            "arm64_32",
            "i386",
            "powerpc64",
            "powerpc64le",
            "riscv64",
            "s390x",
            "wasm32",
            "x86_64",
        ],
    ),
    (
        "targetEnvironments",
        "targetEnvironment",
        &["macCatalyst", "simulator"],
    ),
    (
        "targetRuntimes",
        "_runtime",
        &["_Native", "_ObjC", "_multithreaded"],
    ),
    (
        "targetPointerAuthenticationSchemes",
        "_ptrauth",
        &["_arm64e", "_none"],
    ),
    (
        "targetPointerBitWidth",
        "_pointerBitWidth",
        &["_16", "_32", "_64"],
    ),
    (
        "targetAtomicBitWidths",
        "_hasAtomicBitWidth",
        &["_8", "_16", "_32", "_64", "_128"],
    ),
];

/// What stands before an answer in the compiler's warnings.
const ANSWER: &str = "supercov: ";

/// The conditions of a source that ask for a feature or an attribute, which
/// have too many names to ask for all of them.
pub(crate) fn asked_of(text: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(text);
    let mut found = Vec::new();
    for function in ["hasFeature", "hasAttribute"] {
        for (at, _) in text.match_indices(function) {
            let rest = text[at + function.len()..].trim_start().strip_prefix('(');
            let name = rest
                .map(|rest| word_of(rest.trim_start()))
                .unwrap_or_default();
            if !name.is_empty() {
                found.push(format!("{function}({name})"));
            }
        }
    }
    // `$Feature` is the older way to ask.
    let conditions = text.lines().map(str::trim_start);
    for line in conditions.filter(|line| line.starts_with("#if") || line.starts_with("#elseif")) {
        let names = line.split('$').skip(1).map(word_of);
        let names = names.filter(|name| !name.is_empty());
        found.extend(names.map(|name| format!("hasFeature({name})")));
    }
    found
}

fn word_of(text: &str) -> &str {
    let is_of_word = |letter: char| letter.is_alphanumeric() || letter == '_';
    let end = text
        .find(|letter| !is_of_word(letter))
        .unwrap_or(text.len());
    &text[..end]
}

/// The answers to all of it and to `names`, as Swift 6.3 prints them, for what
/// is compiled with `words`. The question lies in `place` meanwhile.
pub(crate) fn ask(
    toolchain: &Toolchain,
    place: &Path,
    words: &[String],
    names: &BTreeSet<String>,
) -> Result<Value, String> {
    let kinds = KINDS.iter().flat_map(|(_, function, names)| {
        names.iter().map(move |name| format!("{function}({name})"))
    });
    let others = ["_endian(big)".to_owned()].into_iter();
    let conditions = kinds.chain(others).chain(names.iter().cloned());
    let questions = conditions
        .map(|asked| format!("#if {asked}\n#warning(\"{ANSWER}{asked}\")\n#endif\n"))
        .collect::<String>();
    let file = place.join("questions.swift");
    // fault-site: swift-facts.questions
    fs::write(&file, questions).map_err(|error| failed(&file, error))?;
    let path = file.display().to_string();
    let mut arguments = vec!["-frontend", "-typecheck", "-parse-stdlib", &path];
    arguments.extend(words.iter().map(String::as_str));
    let output = toolchain.run("swiftc", &arguments, None);
    let _ = fs::remove_file(&file);
    let said = String::from_utf8_lossy(&output?.stderr).into_owned();
    let said = said.lines().filter_map(|line| {
        let (_, answer) = line.split_once(": warning: ")?;
        answer.strip_prefix(ANSWER)
    });
    Ok(facts(&said.collect(), toolchain, words, names))
}

fn facts(
    said: &BTreeSet<&str>,
    toolchain: &Toolchain,
    words: &[String],
    names: &BTreeSet<String>,
) -> Value {
    let of = |function: &str| {
        let answers = said.iter().filter_map(|answer| answer.split_once('('));
        let answers = answers.filter(|(asked, _)| *asked == function);
        let names = answers.map(|(_, name)| name.trim_end_matches(')').to_owned());
        names.collect::<Vec<_>>()
    };
    let widths = |function: &str| {
        let widths = of(function).into_iter();
        let widths = widths.filter_map(|width| width.trim_start_matches('_').parse::<u64>().ok());
        widths.collect::<Vec<_>>()
    };
    let value_of = |flag: &str| {
        let pairs = words.windows(2).filter(|pair| pair[0] == flag);
        pairs.map(|pair| pair[1].clone()).collect::<Vec<_>>()
    };
    let compiler = numbers(
        toolchain
            .identity
            .split("version ")
            .nth(1)
            .unwrap_or_default(),
    );
    let mode = value_of("-swift-version").pop().unwrap_or_default();
    let mode = match mode.as_str() {
        "4" => vec![4, 1, 50],
        "5" => vec![5, 10],
        "6" => compiler.clone(),
        mode => numbers(mode),
    };
    let mut facts = json!({
        "asked": names,
        "attributes": of("hasAttribute"),
        "features": of("hasFeature"),
        "customConditions": value_of("-D"),
        "compilerVersion": { "components": compiler },
        "languageMode": { "components": mode },
        "endianness": if said.contains("_endian(big)") { "big" } else { "little" },
    });
    // Asked for by another name in each version, and never but one of these.
    let format = if said.contains("os(macOS)") {
        "MachO"
    } else {
        "ELF"
    };
    facts["targetObjectFileFormats"] = json!([format]);
    for (kind, function, _) in KINDS {
        facts[kind] = match function {
            "_pointerBitWidth" => widths(function).pop().unwrap_or(64).into(),
            "_hasAtomicBitWidth" => widths(function).into(),
            _ => of(function).into(),
        };
    }
    facts
}

/// The numbers of `6.2.4 (…)`.
fn numbers(version: &str) -> Vec<u64> {
    let version = version.split([' ', '-']).next().unwrap_or_default();
    let numbers = version.split('.').map(|number| number.parse().ok());
    numbers.map_while(|number| number).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_s_questions_are_those_of_features_and_attributes() {
        let text = b"#if hasFeature(Macros) && compiler(>=6)\n#elseif $Typed_Throws && $\n#endif\n// hasAttribute ( main ), hasFeature, hasAttribute()\nlet a = $0\n";
        assert_eq!(
            asked_of(text),
            [
                "hasFeature(Macros)",
                "hasAttribute(main)",
                "hasFeature(Typed_Throws)"
            ]
        );
    }

    #[test]
    fn a_language_mode_is_the_version_that_the_compiler_takes_it_for() {
        let toolchain = Toolchain {
            environment: Vec::new(),
            identity: "Swift version 6.2.4 (swift-6.2.4-RELEASE) /usr".into(),
            version: (6, 2),
            modules: Vec::new(),
            host: "/usr".into(),
        };
        let said = BTreeSet::from(["os(Linux)", "_endian(big)", "_hasAtomicBitWidth(_64)"]);
        let facts = |mode: &str| {
            let words = ["-D", "LOUD", "-swift-version", mode].map(str::to_owned);
            facts(&said, &toolchain, &words, &BTreeSet::new())
        };
        for (mode, version) in [
            ("4", json!([4, 1, 50])),
            ("4.2", json!([4, 2])),
            ("5", json!([5, 10])),
            ("6", json!([6, 2, 4])),
        ] {
            assert_eq!(facts(mode)["languageMode"]["components"], version, "{mode}");
        }
        let mac = BTreeSet::from(["os(macOS)"]);
        let mac = super::facts(&mac, &toolchain, &[], &BTreeSet::new());
        assert_eq!(mac["targetObjectFileFormats"], json!(["MachO"]));
        let facts = facts("6");
        assert_eq!(facts["targetOSs"], json!(["Linux"]));
        assert_eq!(facts["targetObjectFileFormats"], json!(["ELF"]));
        assert_eq!(facts["customConditions"], json!(["LOUD"]));
        assert_eq!(facts["targetAtomicBitWidths"], json!([64]));
        assert_eq!(facts["targetPointerBitWidth"], 64);
        assert_eq!(facts["endianness"], "big");
    }

    /// A compiler that cannot be started answers nothing.
    #[test]
    fn a_question_that_is_not_answered_is_an_error() {
        let toolchain = Toolchain {
            environment: vec![("PATH".into(), "/nowhere".into())],
            identity: String::new(),
            version: (6, 2),
            modules: Vec::new(),
            host: "/usr".into(),
        };
        let place = std::env::temp_dir();
        let why = ask(&toolchain, &place, &[], &BTreeSet::new()).unwrap_err();
        assert!(why.starts_with("swiftc: "), "{why}");
    }
}
