//! What an Xcode build compiles, and how.
//!
//! Xcode plans a build before it starts one, and writes the plan down: every
//! file of every target with the compiler's own words, for the platform that is
//! asked for and with all settings in place. So a build is started, stopped at
//! its first step, and the one that follows goes by the same plan.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::csharp_tools::{failed, last_lines};
use crate::fault_fs as fs;
use crate::fault_process::{Launch as _, Reap as _};

/// One target's Swift.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Compiled {
    pub(crate) target: String,
    /// Whether it is a bundle of tests.
    pub(crate) is_tests: bool,
    pub(crate) sources: Vec<String>,
    /// What the compiler is given.
    pub(crate) words: Vec<String>,
}

/// Said before the path of the plan, which is not all there yet.
const PLANNED: &str = "Build description path: ";

/// The part of a plan with the command of each step.
const COMMANDS: &str = "task-store.msgpack";

/// Has `xcodebuild` plan what `words` ask for, whose build goes to `derived`.
pub(crate) fn plan(
    environment: &[(OsString, OsString)],
    words: &[String],
    from: &Path,
    derived: &Path,
) -> Result<Vec<Compiled>, String> {
    // One that it has already it says nothing of.
    let plans = derived.join("Build/Intermediates.noindex/XCBuildData");
    for entry in fs::read_dir(&plans).into_iter().flatten().flatten() {
        if entry.path().extension() == Some("xcbuilddata".as_ref()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let mut command = Command::new(crate::swift_tools::found(environment, "xcodebuild"));
    command
        .args(words.iter().filter(|word| *word != "-quiet"))
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .current_dir(from)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let unread = |error| format!("xcodebuild: {error}");
    // fault-site: xcode-plan.start
    let mut child = command.launch().map_err(unread)?;
    let mut said = Vec::new();
    let mut plan = None;
    if let Some(output) = child.stdout.take() {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        while plan.is_none() && output.read_until(b'\n', &mut line).unwrap_or_default() > 0 {
            let text = String::from_utf8_lossy(&line);
            plan = text
                .strip_prefix(PLANNED)
                .map(|path| PathBuf::from(path.trim_end()));
            said.append(&mut line);
        }
        if let Some(plan) = &plan {
            // The plan is written by a service of the build's, at no hurry: on
            // a busy machine a whole build may end before that. A build that
            // is held does not, and its service goes on.
            send(child.id(), Signal::Hold);
            await_commands(plan);
            send(child.id(), Signal::End);
            send(child.id(), Signal::GoOn);
        }
        let _ = output.read_to_end(&mut Vec::new());
    }
    // fault-site: xcode-plan.wait
    child.reap().map_err(unread)?;
    let plan = plan.ok_or_else(|| format!("xcodebuild: {}", last_lines(&said)))?;
    let read = |name: &str| {
        let file = plan.join(name);
        // fault-site: xcode-plan.read
        fs::read(&file).map_err(|error| failed(&file, error))
    };
    let manifest = serde_json::from_slice(&read("manifest.json")?)
        .map_err(|error| format!("{}: {error}", plan.display()))?;
    let found = compiled(&manifest, &read(COMMANDS)?);
    if found.is_empty() {
        return Err("Xcode's plan of the build has no Swift in it".into());
    }
    Ok(found)
}

/// Waits until the commands of a plan, the last of it, are all there.
fn await_commands(plan: &Path) {
    let store = plan.join(COMMANDS);
    let mut had = 0;
    for _ in 0..WAITS {
        let has = fs::metadata(&store).map_or(0, |store| store.len());
        if has > 0 && has == had {
            return;
        }
        had = has;
        std::thread::sleep(WAIT);
    }
}

/// How often, and for how long each time: two minutes in all.
const WAITS: u32 = 6_000;
const WAIT: Duration = Duration::from_millis(20);

/// What a build is told: to end is what a terminal's Ctrl-C tells it.
#[derive(Clone, Copy)]
enum Signal {
    Hold = libc::SIGSTOP as isize,
    GoOn = libc::SIGCONT as isize,
    End = libc::SIGINT as isize,
}

fn send(process: u32, signal: Signal) {
    // SAFETY: it is this one's child, and not yet waited for.
    unsafe { libc::kill(process.cast_signed(), signal as i32) };
}

#[derive(Debug, Default, Deserialize)]
struct Manifest {
    commands: BTreeMap<String, Step>,
}

#[derive(Debug, Deserialize)]
struct Step {
    #[serde(default)]
    tool: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    inputs: Vec<String>,
}

/// What a step's name begins with, before what the step does: the target that
/// it is of, for a platform.
fn target_of<'a>(step: &'a str, about: &Step) -> Option<&'a str> {
    Some(step.strip_suffix(&about.description)?.split_once(':')?.1)
}

/// Reads a plan: its steps, and the commands of them all.
fn compiled(manifest: &Manifest, store: &[u8]) -> Vec<Compiled> {
    let makes = |about: &Step| {
        about.description.starts_with("MkDir ") && about.description.ends_with(".xctest")
    };
    let bundles = manifest.commands.iter().filter(|(_, about)| makes(about));
    let bundles = bundles.filter_map(|(step, about)| target_of(step, about));
    let bundles = bundles.collect::<BTreeSet<_>>();
    // A command names the file that its sources are listed in.
    let mut words = BTreeMap::new();
    for command in commands(store) {
        let list = command.iter().find_map(|word| word.strip_prefix('@'));
        if let Some(list) = list.map(str::to_owned) {
            words.insert(list, command);
        }
    }
    let mut found = BTreeMap::new();
    let compiles = |about: &Step| about.tool == "swift-driver-compilation";
    for (step, about) in manifest
        .commands
        .iter()
        .filter(|(_, about)| compiles(about))
    {
        let Some(said) = about.description.strip_prefix("SwiftDriver Compilation ") else {
            continue;
        };
        // `Target normal arm64 com.apple.…`, where a target's name has spaces.
        let mut parts = said.rsplitn(4, ' ').skip(1);
        let (Some(architecture), Some(_), Some(target)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(words) = about.inputs.iter().find_map(|input| words.get(input)) else {
            continue;
        };
        let sources = about
            .inputs
            .iter()
            .filter(|input| input.ends_with(".swift"));
        let compiled = Compiled {
            target: target.to_owned(),
            is_tests: target_of(step, about).is_some_and(|of| bundles.contains(of)),
            sources: sources.cloned().collect(),
            words: words.clone(),
        };
        // One that is built for several is the same code for each, and this
        // machine's is the one that runs.
        let key = target_of(step, about).unwrap_or(step).to_owned();
        if architecture == ARCHITECTURE || !found.contains_key(&key) {
            found.insert(key, compiled);
        }
    }
    found.into_values().collect()
}

/// This machine's, as Apple calls it.
const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x86_64"
};

/// The compiler's commands of all that are in `store`, which has each as a list
/// of texts (<https://github.com/msgpack/msgpack/blob/master/spec.md>).
fn commands(store: &[u8]) -> Vec<Vec<String>> {
    const DRIVER: &[u8] = b"builtin-SwiftDriver";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = store[at..]
        .windows(DRIVER.len())
        .position(|text| text == DRIVER)
    {
        at += next + DRIVER.len();
        let mut words = Vec::new();
        while let Some((text, after)) = text_at(store, at) {
            words.push(String::from_utf8_lossy(text).into_owned());
            at = after;
        }
        found.push(words);
    }
    found
}

/// The text that begins at `at`, and where what follows it does.
fn text_at(store: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let kind = *store.get(at)?;
    let (width, short) = match kind {
        0xa0..=0xbf => (0, usize::from(kind & 0x1f)),
        0xd9 => (1, 0),
        0xda => (2, 0),
        0xdb => (4, 0),
        _ => return None,
    };
    let start = at + 1 + width;
    let length = store.get(at + 1..start)?.iter();
    let length = length.fold(short, |length, byte| length << 8 | usize::from(*byte));
    let end = start.checked_add(length)?;
    Some((store.get(start..end)?, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(commands: &[&[&str]]) -> Vec<u8> {
        let mut store = vec![0x90, 0xc3];
        for command in commands {
            for word in *command {
                match word.len() {
                    length @ 0..32 => store.push(0xa0 | length as u8),
                    length @ 32..256 => store.extend([0xd9, length as u8]),
                    length => {
                        store.push(0xda);
                        store.extend((length as u16).to_be_bytes());
                    }
                }
                store.extend(word.as_bytes());
            }
            store.push(0xc0);
        }
        store
    }

    #[test]
    fn a_plan_says_what_each_target_compiles_and_how() {
        let long = format!("-I{}", "x".repeat(300));
        let step = |target: &str, name: &str| {
            format!("P0:target-{target}-0a1b-SDKROOT:macosx27.3:SDK_VARIANT:macos:Debug:{name}")
        };
        let compile = |target: &str, architecture: &str| {
            let list = format!("/b/{target}-{architecture}.SwiftFileList");
            let said = format!("SwiftDriver Compilation {target} normal {architecture} com.apple");
            let about = serde_json::json!({
                "tool": "swift-driver-compilation",
                "description": said,
                "inputs": [format!("/p/{target}.swift"), list],
            });
            (step(target, &said), about)
        };
        let steps = [
            compile("My App", "arm64"),
            compile("My App", "x86_64"),
            compile("AppTests", "arm64"),
            (
                step("AppTests", "MkDir /b/AppTests.xctest"),
                serde_json::json!({"description": "MkDir /b/AppTests.xctest"}),
            ),
            (
                step("Odd", "SwiftDriver Compilation Odd"),
                serde_json::json!({"tool": "swift-driver-compilation", "description": "SwiftDriver Compilation Odd"}),
            ),
            compile("Unknown", "arm64"),
        ];
        let commands = steps.into_iter().collect::<serde_json::Map<_, _>>();
        let manifest = serde_json::from_value(serde_json::json!({ "commands": commands }));
        let store = stored(&[
            &[
                "builtin-SwiftDriver",
                "--",
                "swiftc",
                "@/b/My App-arm64.SwiftFileList",
                "arm64",
                &long,
            ],
            &[
                "builtin-SwiftDriver",
                "--",
                "swiftc",
                "@/b/My App-x86_64.SwiftFileList",
                "x86_64",
            ],
            &[
                "builtin-SwiftDriver",
                "--",
                "swiftc",
                "@/b/AppTests-arm64.SwiftFileList",
            ],
            &["builtin-SwiftDriver", "of no list"],
        ]);
        let found = compiled(&manifest.unwrap(), &store);
        let told = found.iter().map(|it| (it.target.as_str(), it.is_tests));
        assert_eq!(
            told.collect::<Vec<_>>(),
            [("AppTests", true), ("My App", false)]
        );
        assert_eq!(found[1].sources, ["/p/My App.swift"]);
        assert_eq!(found[1].words[3], ARCHITECTURE);
        assert_eq!(
            found[1].words.len(),
            if ARCHITECTURE == "arm64" { 5 } else { 4 }
        );
    }

    #[test]
    fn a_text_that_is_cut_short_is_none() {
        assert_eq!(text_at(&[0xa2, b'a', b'b'], 0), Some((&b"ab"[..], 3)));
        assert_eq!(text_at(&[0xdb, 0, 0, 0, 1, b'a'], 0), Some((&b"a"[..], 6)));
        for cut in [&[][..], &[0xa2, b'a'], &[0xda, 0], &[0xc3]] {
            assert_eq!(text_at(cut, 0), None, "{cut:?}");
        }
    }
}
