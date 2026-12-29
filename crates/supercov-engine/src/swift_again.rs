//! Runs a package's tests again without SwiftPM, where nothing it would build
//! from has changed.
//!
//! `swift test` compiles the manifest, asks the compiler what it is and looks
//! through the build before it starts a test, which takes longer than the tests
//! of many packages do. So each process of tests says how SwiftPM started it
//! (`say_started` in `runtime/swift/package/sc.c`), and a run that ended well
//! keeps that beside the package. The next `swift test` with the same words,
//! variables and files starts the same processes the same way.
//!
//! What this cannot see in full it leaves to SwiftPM: a manifest that can read
//! more than its own text, a build plugin, options that choose or list tests.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::csharp_tools::short;
use crate::fault_fs as fs;
use crate::swift_build::{Ended, Package, evidence_in, files_below, held, write};
use crate::swift_project::is_manifest;

/// Options of `swift test` that change neither which tests run nor what is
/// said of them, and those that only the build is told.
const PLAIN: [&str; 7] = [
    "--disable-swift-testing",
    "--disable-xctest",
    "--enable-swift-testing",
    "--enable-xctest",
    "--no-parallel",
    "--disable-default-traits",
    "--enable-all-traits",
];
const VALUED: [&str; 13] = [
    "--build-path",
    "--build-system",
    "--configuration",
    "--jobs",
    "--package-path",
    "--scratch-path",
    "--traits",
    "-Xcc",
    "-Xcxx",
    "-Xlinker",
    "-Xswiftc",
    "-c",
    "-j",
];

/// What a file for the events of a process's tests comes after: SwiftPM has one
/// for each process and puts them together.
const EVENTS: [&str; 2] = [
    "--event-stream-output-path",
    "--experimental-event-stream-output",
];

/// What Swift Testing exits with where a process has none of its tests.
const NO_TESTS: i32 = 69;

/// A `swift` of a run, as the stand-in for it notes it.
#[derive(Debug, Serialize, Deserialize)]
struct Asked {
    /// What its build is of, or nothing where that cannot be said.
    key: Option<String>,
}

/// A process of tests, as SwiftPM started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Start {
    /// Its program first. `None` is the file for its tests' events.
    words: Vec<Option<String>>,
    directory: PathBuf,
    /// The variables that SwiftPM gave it itself.
    given: Vec<(String, String)>,
}

/// The starts of a package's tests, and what they hold for.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Again {
    key: String,
    starts: Vec<Start>,
    /// The programs and bundles they name, by when they were written.
    made: Vec<String>,
}

/// What was asked for, by whom and where.
pub(crate) struct Wanted<'a> {
    pub(crate) copy: &'a Path,
    pub(crate) from: &'a Path,
    pub(crate) place: &'a Path,
    pub(crate) package: &'a Package,
    /// The words after `swift`, and Swift's variables.
    pub(crate) words: &'a [String],
    pub(crate) environment: &'a [(OsString, OsString)],
    /// Whether what it says, and its errors, are drawn on a terminal.
    pub(crate) drawn: [bool; 2],
}

fn kept_in(place: &Path) -> PathBuf {
    place.join("again.json")
}

/// A file of the evidence that is about the process `pid`.
fn of_process(place: &Path, pid: u32, ending: &str) -> PathBuf {
    evidence_in(place).join(format!("{pid}.{ending}"))
}

/// Whether `words` ask for a package's tests and nothing else.
fn are_plain(words: &[String]) -> bool {
    let mut rest = words.iter();
    let is_test = rest.next().is_some_and(|verb| verb == "test");
    let mut is_plain = is_test;
    while let Some(word) = rest.next() {
        let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
        let is_valued = VALUED.contains(&name);
        is_plain &= is_valued || PLAIN.contains(&word.as_str());
        if is_valued && name == word {
            rest.next();
        }
    }
    is_plain
}

/// Whether a manifest's answer can be of nothing but its text, the variables
/// and the files beside it.
fn says_all(manifest: &str) -> bool {
    let lines = manifest.lines().map(str::trim_start);
    let mut imports = lines
        .filter(|line| !line.starts_with("//"))
        .filter(|line| line.split_whitespace().any(|word| word == "import"));
    let known = [
        "import PackageDescription",
        "import CompilerPluginSupport",
        "import class Foundation.ProcessInfo",
    ];
    imports.all(|line| known.contains(&line.trim_end()))
        && !manifest
            .replace("Context.environment", "")
            .contains("Context")
        && !["plugins", "systemLibrary", "\"..", "\"/", "\"~"]
            .iter()
            .any(|word| manifest.contains(word))
}

/// Whether a manifest names a package by where it is.
fn has_local(manifest: &str) -> bool {
    let named = manifest.split(".package(").skip(1);
    let mut named = named.filter_map(|rest| rest.split(')').next());
    named.any(|words| words.contains("path:"))
}

/// How a file is on the disk.
pub(crate) fn as_it_is(path: &Path) -> String {
    let told = std::fs::metadata(path).ok();
    let written = told.as_ref().and_then(|told| told.modified().ok());
    let written = written.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let size = told.map(|told| told.len());
    format!("{}\0{size:?}\0{written:?}\n", path.display())
}

impl Wanted<'_> {
    /// Notes what is asked for, and finds the starts to make instead of it.
    pub(crate) fn noted(&self) -> Option<Again> {
        let key = self.key();
        let known = key.as_deref().and_then(|key| self.known(key));
        // What is not noted is not kept.
        self.note(key).ok().and(known)
    }

    /// What a build of it now would be of, where that can be said.
    fn key(&self) -> Option<String> {
        let mut targets = self.package.targets.iter();
        let is_ours = targets.all(|target| target.kind != "test" || target.is_tests());
        if !is_ours || !are_plain(self.words) {
            return None;
        }
        let mut key = Sha256::new();
        key.update(format!("{:?}\0{:?}\0", self.words, self.drawn));
        key.update(self.from.as_os_str().as_encoded_bytes());
        key.update(self.package.state());
        let mut environment = self.environment.to_vec();
        environment.sort();
        key.update(format!("{environment:?}"));
        // Where a package of the system's was put in or taken out.
        for of_system in ["/var/lib/dpkg/status", "/var/lib/rpm/rpmdb.sqlite"] {
            key.update(as_it_is(Path::new(of_system)));
        }
        let root = self.copy.join(&self.package.directory);
        let mut texts = Vec::new();
        let mut says = true;
        let mut see = |path: &Path, is_of_a_dependency: bool| {
            key.update(as_it_is(path));
            let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
            if is_manifest(name) {
                let local = path.strip_prefix(self.copy).unwrap_or(path);
                let is_ours = local
                    .to_str()
                    .is_some_and(|local| self.package.written.contains_key(local));
                let text = match is_ours {
                    true => self.place.join("authored").join(local),
                    false => path.to_owned(),
                };
                // fault-site: swift-again.manifest
                let text = fs::read_to_string(text).unwrap_or_else(|_| "import".into());
                let is_own = is_of_a_dependency || path.parent() == Some(&root);
                texts.push((is_own, text));
            }
            if path.is_symlink() {
                let whole = std::fs::canonicalize(path);
                says &= whole.is_ok_and(|whole| whole.starts_with(self.copy));
            }
        };
        let checkouts = self.copy.join(&self.package.output).join("checkouts");
        let checkouts = std::fs::read_dir(checkouts).into_iter().flatten().flatten();
        let checkouts = checkouts.flat_map(|checkout| std::fs::read_dir(checkout.path()));
        let mut manifests = checkouts
            .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
            .filter(|path| {
                let name = path.file_name().and_then(OsStr::to_str);
                name.is_some_and(is_manifest)
            })
            .collect::<Vec<_>>();
        manifests.sort();
        files_below(self.copy, &mut |path| see(path, false));
        manifests.iter().for_each(|path| see(path, true));
        // A package beside this one is of its build only where it says so.
        let around = texts
            .iter()
            .any(|(is_own, text)| *is_own && has_local(text));
        let mut own = texts.iter().filter(|(is_own, _)| *is_own || around);
        (says && own.all(|(_, text)| says_all(text))).then(|| short(key))
    }

    /// Notes that a `swift` is about to be started in this process's place,
    /// and tells the tests' processes how to know it: by its number, and by
    /// the variables it was given.
    fn note(&self, key: Option<String>) -> Result<(), String> {
        let pid = std::process::id();
        let asked = serde_json::to_vec(&Asked { key }).expect("plain data serializes");
        write(&of_process(self.place, pid, "asked"), &asked)?;
        tell(self.place, pid, self.environment)
    }

    /// The starts to make again, where there are any for `key`.
    fn known(&self, key: &str) -> Option<Again> {
        let known = std::fs::read(kept_in(self.place)).ok()?;
        let known = serde_json::from_slice::<Again>(&known).ok()?;
        let is_same = known.key == key && known.made == made_of(&known.starts, self.copy);
        is_same.then_some(known)
    }
}

/// Tells the processes that `pid` starts what it was given itself.
pub(crate) fn tell(
    place: &Path,
    pid: u32,
    environment: &[(OsString, OsString)],
) -> Result<(), String> {
    let sum = sum_of(environment).to_string();
    write(&of_process(place, pid, "given"), sum.as_bytes())
}

/// Every variable's name and value but those that a build's tools set
/// themselves, added up: the order they are in is nobody's.
fn sum_of(environment: &[(OsString, OsString)]) -> u64 {
    let texts = environment
        .iter()
        .map(|(name, value)| [name.as_encoded_bytes(), b"=", value.as_encoded_bytes()].concat());
    let texts = texts.filter(|text| !is_of_the_build(text));
    texts.fold(0, |sum, text| {
        let one = text.iter().fold(0xcbf2_9ce4_8422_2325, |sum: u64, byte| {
            (sum ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
        });
        sum.wrapping_add(one)
    })
}

/// The same as in `sc.c`, which writes these alone down: none is a secret.
fn is_of_the_build(text: &[u8]) -> bool {
    let known: [&[u8]; 12] = [
        b"CPATH=",
        b"DYLD_",
        b"LD_LIBRARY_PATH=",
        b"LIBRARY_PATH=",
        b"LLVM_PROFILE_FILE=",
        b"MANPATH=",
        b"NO_COLOR=",
        b"SDKROOT=",
        b"SUPERCOV_SWIFT_",
        b"SWIFT_TESTING_",
        b"XCTest",
        b"_=",
    ];
    known.iter().any(|start| text.starts_with(start))
}

/// How what the starts name in the copy is on the disk.
fn made_of(starts: &[Start], copy: &Path) -> Vec<String> {
    let words = starts.iter().flat_map(|start| start.words.iter().flatten());
    let paths = words.map(Path::new).filter(|path| path.starts_with(copy));
    paths.map(as_it_is).collect()
}

/// What a process of tests wrote of its start: its directory, how many words
/// it had, those and its variables, each with a zero after it.
fn start_of(said: &[u8]) -> Option<Start> {
    let said = std::str::from_utf8(said.strip_suffix(b"\0")?).ok()?;
    let (directory, said) = said.split_once('\0')?;
    let directory = PathBuf::from(directory);
    let (count, said) = said.split_once('\0')?;
    let count = count.parse::<usize>().ok()?;
    let mut parts = said.split('\0');
    let words = parts.by_ref().take(count).map(str::to_owned);
    let words = words.collect::<Vec<_>>();
    // One that lists tests says so to SwiftPM alone.
    let lists = words
        .iter()
        .any(|word| word == "--list-tests" || word.ends_with("swiftpm-xctest-helper"));
    let is_whole = words.len() == count && Path::new(words.first()?).is_absolute();
    let given = parts.filter_map(|variable| variable.split_once('='));
    let given = given.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let given = given.collect();
    let is_events = |at: usize| {
        let before = at.checked_sub(1).map(|before| words[before].as_str());
        before.is_some_and(|before| EVENTS.contains(&before))
    };
    let told = words.iter().enumerate();
    let told = told.map(|(at, word)| (!is_events(at)).then(|| word.clone()));
    let told = told.collect::<Vec<_>>();
    // SwiftPM may have had a file of its own for something else.
    let mut paths = told.iter().flatten().map(Path::new);
    let is_there = paths.all(|path| !path.is_absolute() || path.exists());
    (is_whole && is_there && !lists).then_some(Start {
        words: told,
        directory,
        given,
    })
}

/// Keeps how the tests of a run that ended well were started, for the next,
/// where one `swift` was all it was. `places` are its packages'.
pub(crate) fn keep(copy: &Path, places: &[&Path], ended_well: bool) {
    let ending = |place: &Path, ending: &str| {
        let entries = std::fs::read_dir(evidence_in(place)).into_iter().flatten();
        let paths = entries.flatten().map(|entry| entry.path());
        let mut paths = paths
            .filter(|path| path.extension() == Some(ending.as_ref()))
            .collect::<Vec<_>>();
        paths.sort();
        paths
    };
    let mut asked = places.iter().flat_map(|place| {
        let asked = ending(place, "asked").into_iter();
        asked.map(move |path| (*place, path))
    });
    let only = asked.next().filter(|_| asked.next().is_none());
    let again = only.filter(|_| ended_well).and_then(|(place, path)| {
        let asked = std::fs::read(&path).ok()?;
        let key = serde_json::from_slice::<Asked>(&asked).ok()?.key?;
        let said = ending(place, "start").into_iter();
        let starts = said.map(|path| start_of(&std::fs::read(path).ok()?));
        let starts = starts.collect::<Option<Vec<_>>>()?;
        let made = made_of(&starts, copy);
        (!starts.is_empty()).then_some((place, Again { key, starts, made }))
    });
    for place in places {
        let mine = again.as_ref().filter(|(of, _)| of == place);
        // Without it the next run is SwiftPM's.
        let _ = match mine {
            Some((_, again)) => {
                let again = serde_json::to_vec(again).expect("plain data serializes");
                write(&kept_in(place), &again)
            }
            None => std::fs::remove_file(kept_in(place)).map_err(|error| error.to_string()),
        };
    }
}

impl Again {
    /// Starts each process as SwiftPM did, one after another, and says what
    /// they say where it did. Returns what it exits with.
    pub(crate) fn run(&self, wanted: &Wanted) -> i32 {
        let ended = self.starts.iter().enumerate().map(|(at, start)| {
            let ending = format!("{at}.events");
            let events = of_process(wanted.place, std::process::id(), &ending);
            let words = start.words.iter();
            let mut words = words.map(|word| match word {
                Some(word) => OsStr::new(word),
                None => events.as_os_str(),
            });
            let program = PathBuf::from(words.next().unwrap_or_default());
            let mut command = Command::new(&program);
            let given = start.given.iter();
            command
                .args(words)
                .current_dir(&start.directory)
                .env_clear()
                .envs(wanted.environment.iter().map(|(name, value)| (name, value)))
                .envs(given.map(|(name, value)| (name, value)));
            let said = said_of(&command);
            let (ended, _) = held(command, &program, Some(false), |_| (), || true);
            (ended, said)
        });
        // Those after one that fails run too.
        let failed = ended.filter(|(ended, said)| failed(*ended, said)).count();
        i32::from(failed > 0)
    }
}

/// The words that a process is started with.
fn said_of(command: &Command) -> String {
    let words = std::iter::once(command.get_program()).chain(command.get_args());
    let words = words.map(OsStr::to_string_lossy).collect::<Vec<_>>();
    words.join(" ")
}

/// Whether tests ended badly, and says so where SwiftPM does.
fn failed(ended: Ended, said: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        let signal = ended.and_then(|status| status.signal());
        let signal =
            signal.filter(|signal| ![libc::SIGINT, libc::SIGKILL, libc::SIGTERM].contains(signal));
        if let Some(signal) = signal {
            eprintln!("error: Process '{said}' exited with unexpected signal code {signal}");
        }
    }
    #[cfg(not(unix))]
    let _ = said;
    let code = ended.and_then(|status| status.code());
    !matches!(code, Some(0 | NO_TESTS))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::process::ExitStatusExt as _;

    use super::*;
    use crate::swift_build::Target;

    const MANIFEST: &str = "// swift-tools-version: 6.0\nimport PackageDescription\n";

    /// A copy with a package in it, taken away afterwards.
    struct Copy {
        root: PathBuf,
        package: Package,
        words: Vec<String>,
        environment: Vec<(OsString, OsString)>,
    }

    impl Copy {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("supercov-again-{name}-{}", std::process::id()));
            let root = root.canonicalize().unwrap_or_else(|_| {
                std::fs::create_dir_all(&root).unwrap();
                root.canonicalize().unwrap()
            });
            let mut package = Package::default();
            package.output = ".build".into();
            let copy = Self {
                root,
                package,
                words: vec!["test".into()],
                environment: vec![("A".into(), "1".into()), ("B".into(), "2".into())],
            };
            copy.write("Package.swift", MANIFEST);
            copy.write("Sources/one.swift", "let one = 1\n");
            copy
        }

        fn write(&self, path: &str, text: &str) {
            write(&self.root.join(path), text.as_bytes()).unwrap();
        }

        fn place(&self) -> PathBuf {
            self.root.join(".place")
        }

        fn wanted<T>(&self, asks: impl FnOnce(&Wanted) -> T) -> T {
            asks(&Wanted {
                copy: &self.root,
                from: &self.root,
                place: &self.place(),
                package: &self.package,
                words: &self.words,
                environment: &self.environment,
                drawn: [false; 2],
            })
        }

        fn key(&self) -> Option<String> {
            self.wanted(|wanted| wanted.key())
        }

        /// Writes what a process of tests would of its start.
        fn started(&self, at: &str, words: &[&str]) {
            let mut said = format!("{}\0{}\0", self.root.display(), words.len());
            for word in words.iter().chain(&["NO_COLOR=1"]) {
                said += &format!("{word}\0");
            }
            write(
                &evidence_in(&self.place()).join(format!("{at}.start")),
                said.as_bytes(),
            )
            .unwrap();
        }

        fn keep(&self, ended_well: bool) -> bool {
            keep(&self.root, &[&self.place()], ended_well);
            kept_in(&self.place()).is_file()
        }
    }

    impl Drop for Copy {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn only_a_command_for_all_tests_is_plain() {
        for (command, is) in [
            ("test", true),
            ("test -c release --package-path . --no-parallel", true),
            ("test --configuration=release -Xswiftc -DX", true),
            ("test --filter One", false),
            ("test --parallel", false),
            ("test --enable-code-coverage", false),
            ("test --no-parallel=yes", false),
            ("build", false),
            ("", false),
        ] {
            let words = command.split_whitespace().map(str::to_owned);
            assert_eq!(are_plain(&words.collect::<Vec<_>>()), is, "{command}");
        }
    }

    #[test]
    fn a_manifest_that_can_read_more_than_its_text_says_so() {
        for (more, is) in [
            ("", true),
            ("// import Foundation", true),
            ("import class Foundation.ProcessInfo", true),
            ("let a = Context.environment[\"A\"]", true),
            ("let a = Context.gitInformation", false),
            ("import Foundation", false),
            ("@preconcurrency import Foundation", false),
            (".target(name: \"A\", plugins: [])", false),
            (".systemLibrary(name: \"A\")", false),
            (".package(path: \"../Other\")", false),
            (".package(path: \"/Other\")", false),
            (".package(path: \"~/Other\")", false),
        ] {
            assert_eq!(says_all(&format!("{MANIFEST}{more}\n")), is, "{more}");
        }
        assert!(has_local(
            ".package(url: \"a\", from: \"1.0\"), .package(path: \"Other\")"
        ));
        assert!(!has_local(
            ".package(url: \"a\", from: \"1.0\"), .target(name: \"A\", path: \"B\")"
        ));
    }

    /// A build is of its words, its variables and its files, and of nothing
    /// that can be told where a part of it is out of sight.
    #[test]
    fn a_key_is_of_all_that_a_build_is_of() {
        let mut copy = Copy::new("key");
        let key = copy.key();
        assert!(key.is_some());
        copy.environment.reverse();
        assert_eq!(copy.key(), key);
        copy.environment[0].1 = "3".into();
        let other = copy.key();
        assert!(other.is_some() && other != key);
        copy.write("Sources/note.txt", "for a test");
        let more = copy.key();
        assert!(more.is_some() && more != other);
        // The manifest is read as the project has it.
        let written = r#"{"Package.swift":{"from":"","to":""}}"#;
        copy.package.written = serde_json::from_str(written).unwrap();
        assert_eq!(copy.key(), None);
        write(
            &copy.place().join("authored/Package.swift"),
            MANIFEST.as_bytes(),
        )
        .unwrap();
        assert!(copy.key().is_some());
        // A package beside it is of its build only where it says so.
        copy.write("Other/Package.swift", "import Foundation\n");
        assert!(copy.key().is_some());
        let named = format!("{MANIFEST}let a = [.package(path: \"Other\")]\n");
        write(
            &copy.place().join("authored/Package.swift"),
            named.as_bytes(),
        )
        .unwrap();
        assert_eq!(copy.key(), None);
        copy.write("Other/Package.swift", MANIFEST);
        assert!(copy.key().is_some());
        // So is what was fetched for it.
        copy.write(".build/checkouts/far/Package.swift", MANIFEST);
        let fetched = copy.key();
        assert!(fetched.is_some());
        copy.write(".build/checkouts/far/Package.swift", "import Foundation\n");
        assert_eq!(copy.key(), None);
        copy.write(".build/checkouts/far/Package.swift", MANIFEST);
        let link = copy.root.join("Sources/link.swift");
        symlink(copy.root.join("Sources/one.swift"), &link).unwrap();
        assert!(copy.key().is_some());
        std::fs::remove_file(&link).unwrap();
        symlink("/etc/hosts", &link).unwrap();
        assert_eq!(copy.key(), None);
        std::fs::remove_file(&link).unwrap();
        copy.package.targets.push(Target {
            kind: "test".into(),
            ..Target::default()
        });
        assert_eq!(copy.key(), None);
    }

    /// What is kept is started again: with the variables SwiftPM gave, a file
    /// for each process's events, and all of them whatever one ends with.
    #[test]
    fn what_ran_well_is_started_again_as_it_was() {
        let copy = Copy::new("starts");
        copy.write("run.sh", "echo \"$NO_COLOR $A $2\" >> said\n[ \"$2\" = \"$(cat fails 2>/dev/null)\" ] && kill -11 $$\nexit $1\n");
        let script = copy.root.join("run.sh").display().to_string();
        copy.started("1", &["/bin/sh", &script, "0", "one"]);
        copy.started(
            "2",
            &[
                "/bin/sh",
                &script,
                "69",
                "--event-stream-output-path",
                "/gone/events",
            ],
        );
        copy.wanted(|wanted| assert!(wanted.noted().is_none()));
        assert!(copy.keep(true));
        let run = || copy.wanted(|wanted| wanted.noted().map(|again| again.run(wanted)));
        assert_eq!(run(), Some(0));
        let said = || std::fs::read_to_string(copy.root.join("said")).unwrap();
        assert_eq!(said(), "1 1 one\n1 1 --event-stream-output-path\n");
        // What the tests wrote is new to a build.
        assert_eq!(run(), None);
        std::fs::remove_file(copy.root.join("said")).unwrap();
        copy.wanted(|wanted| {
            let again = wanted.noted().unwrap();
            // Not a file the key is of.
            write(&copy.root.join("fails"), b"one").unwrap();
            assert_eq!(again.run(wanted), 1);
        });
        assert_eq!(said().lines().count(), 2);
        // A program that was built again since is another.
        std::fs::remove_file(copy.root.join("said")).unwrap();
        std::fs::remove_file(copy.root.join("fails")).unwrap();
        let known = std::fs::read_to_string(kept_in(&copy.place())).unwrap();
        let known = known.replace("run.sh\\u0000", "run.sh\\u00001");
        write(&kept_in(&copy.place()), known.as_bytes()).unwrap();
        assert_eq!(run(), None);
    }

    /// Nothing is kept of a run that says too little, or more than one thing.
    #[test]
    fn what_is_not_known_in_full_is_not_kept() {
        let copy = Copy::new("kept");
        assert!(!copy.keep(true));
        copy.wanted(|wanted| assert!(wanted.noted().is_none()));
        assert!(!copy.keep(true));
        copy.started("1", &["/bin/sh"]);
        assert!(copy.keep(true));
        assert!(!copy.keep(false));
        for words in [
            &["sh"][..],
            &[],
            &["/bin/sh", "--list-tests"],
            &["/bin/sh", "/bin/swiftpm-xctest-helper"],
            &["/bin/sh", "/gone/tests.xml"],
        ] {
            copy.started("2", words);
            assert!(!copy.keep(true), "{words:?}");
        }
        let second = evidence_in(&copy.place()).join("2.start");
        for said in [
            &b"\xff\0"[..],
            b"/\0",
            b"/\0many\0",
            b"/\0many\0/bin/sh\0",
            b"/\x003\0/bin/sh\0",
            b"cut",
        ] {
            write(&second, said).unwrap();
            assert!(!copy.keep(true), "{said:?}");
        }
        std::fs::remove_file(&second).unwrap();
        std::fs::create_dir(&second).unwrap();
        assert!(!copy.keep(true));
        std::fs::remove_dir(second).unwrap();
        assert!(copy.keep(true));
        // What was kept, and what the key was, have to be read again.
        write(&kept_in(&copy.place()), b"cut").unwrap();
        copy.wanted(|wanted| assert!(wanted.known("a").is_none()));
        let asked = of_process(&copy.place(), std::process::id(), "asked");
        let said = std::fs::read(&asked).unwrap();
        write(&asked, b"cut").unwrap();
        assert!(!copy.keep(true));
        std::fs::remove_file(&asked).unwrap();
        std::fs::create_dir(&asked).unwrap();
        assert!(!copy.keep(true));
        std::fs::remove_dir(&asked).unwrap();
        write(&asked, &said).unwrap();
        assert!(copy.keep(true));
        // Another `swift` of the same run, which nothing is known of.
        write(&of_process(&copy.place(), 1, "asked"), b"{}").unwrap();
        assert!(!copy.keep(true));
    }

    #[test]
    fn only_a_process_that_ended_well_has_not_failed() {
        for (raw, has) in [
            (0, false),
            (69 << 8, false),
            (1 << 8, true),
            (9, true),
            (11, true),
        ] {
            let ended = Some(std::process::ExitStatus::from_raw(raw));
            assert_eq!(failed(ended, "tests"), has, "{raw}");
        }
        assert!(failed(None, "tests"));
    }

    #[test]
    fn a_manifest_that_cannot_be_read_says_nothing() {
        let copy = Copy::new("unread");
        let fault = "fs.read_to_string#swift-again.manifest";
        assert_eq!(crate::fault::during(fault, || copy.key()), None);
        // Where nothing can be noted nothing is asked for again.
        write(&copy.place(), b"").unwrap();
        copy.wanted(|wanted| assert!(wanted.noted().is_none()));
    }
}
